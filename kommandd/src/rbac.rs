//! Who may do what. The user's own rights are asked to the cluster (SelfSubjectAccessReview and
//! SelfSubjectRulesReview); a ServiceAccount's, and "who can", are computed here from Roles,
//! ClusterRoles and their bindings, with the API server's own matching rules. The computation is pure.
//!
//! It sees RBAC only: the `system:masters` group and other authorizers (a cloud's IAM, the node
//! authorizer, a webhook) may allow more.
// Handlers return `Response` as the error: the size is irrelevant on this path.
#![allow(clippy::result_large_err)]

use std::collections::{BTreeMap, HashMap, HashSet};

use axum::{
    extract::{Query, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    Json,
};
use k8s_openapi::api::{
    authorization::v1::{
        NonResourceAttributes, ResourceAttributes, SelfSubjectAccessReview,
        SelfSubjectAccessReviewSpec, SelfSubjectRulesReview, SelfSubjectRulesReviewSpec,
    },
    rbac::v1::{ClusterRole, ClusterRoleBinding, PolicyRule, Role, RoleBinding, RoleRef, Subject},
};
use k8s_openapi::apimachinery::pkg::apis::meta::v1::LabelSelector;
use kube::{
    api::{Api, ListParams, PostParams},
    Resource,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::{
    discovery,
    objects::{plain, valid_label, valid_name, valid_subdomain, API_TIMEOUT},
    server::{bad_request, failure, known_ctx, AppState},
};

// ---- the model (pure) --------------------------------------------------------------------------

/// Everything the answer depends on.
#[derive(Default)]
pub struct Rbac {
    pub roles: Vec<Role>,
    pub cluster_roles: Vec<ClusterRole>,
    pub bindings: Vec<RoleBinding>,
    pub cluster_bindings: Vec<ClusterRoleBinding>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize)]
#[serde(tag = "kind")]
pub enum Who {
    User { name: String },
    Group { name: String },
    ServiceAccount { namespace: String, name: String },
}

/// One role given to one subject, somewhere.
struct Grant<'a> {
    who: Who,
    /// `None`: the whole cluster.
    ns: Option<&'a str>,
    binding: &'a str,
    role: &'a RoleRef,
    rules: Vec<&'a PolicyRule>,
}

/// As the API server reads a subject: a ServiceAccount without a namespace is in its binding's.
fn who(s: &Subject, binding_ns: Option<&str>) -> Option<Who> {
    let name = s.name.clone();
    match s.kind.as_str() {
        "User" => Some(Who::User { name }),
        "Group" => Some(Who::Group { name }),
        "ServiceAccount" => {
            let ns = s
                .namespace
                .as_deref()
                .filter(|n| !n.is_empty())
                .or(binding_ns)?;
            Some(Who::ServiceAccount {
                namespace: ns.into(),
                name,
            })
        }
        _ => None,
    }
}

fn selects(s: &LabelSelector, labels: &BTreeMap<String, String>) -> bool {
    let all = s
        .match_labels
        .iter()
        .flatten()
        .all(|(k, v)| labels.get(k) == Some(v));
    all && s.match_expressions.iter().flatten().all(|e| {
        let v = labels.get(&e.key);
        let among = |v: &String| e.values.iter().flatten().any(|x| x == v);
        match e.operator.as_str() {
            "In" => v.is_some_and(among),
            "NotIn" => !v.is_some_and(among),
            "Exists" => v.is_some(),
            "DoesNotExist" => v.is_none(),
            _ => false,
        }
    })
}

impl Rbac {
    /// A ClusterRole's rules, and those of the roles it aggregates: the controller copies them into
    /// it, but a role just created may not be copied yet.
    fn cluster_rules<'a>(&'a self, name: &str, seen: &mut HashSet<&'a str>) -> Vec<&'a PolicyRule> {
        let find = |c: &&ClusterRole| c.metadata.name.as_deref() == Some(name);
        let Some(role) = self.cluster_roles.iter().find(find) else {
            return Vec::new(); // a binding may name a role that does not exist: it gives nothing
        };
        if !seen.insert(role.metadata.name.as_deref().unwrap_or("")) {
            return Vec::new();
        }
        let mut out: Vec<&PolicyRule> = role.rules.iter().flatten().collect();
        let selectors = role
            .aggregation_rule
            .iter()
            .flat_map(|a| a.cluster_role_selectors.iter().flatten());
        let none = BTreeMap::new();
        for s in selectors {
            for c in &self.cluster_roles {
                if selects(s, c.metadata.labels.as_ref().unwrap_or(&none)) {
                    let more = self.cluster_rules(c.metadata.name.as_deref().unwrap_or(""), seen);
                    for r in more {
                        if !out.contains(&r) {
                            out.push(r);
                        }
                    }
                }
            }
        }
        out
    }

    fn rules<'a>(&'a self, r: &RoleRef, ns: Option<&str>) -> Vec<&'a PolicyRule> {
        match (r.kind.as_str(), ns) {
            ("ClusterRole", _) => self.cluster_rules(&r.name, &mut HashSet::new()),
            ("Role", Some(ns)) => self
                .roles
                .iter()
                .filter(|x| {
                    x.metadata.namespace.as_deref() == Some(ns)
                        && x.metadata.name.as_deref() == Some(&r.name)
                })
                .flat_map(|x| x.rules.iter().flatten())
                .collect(),
            _ => Vec::new(),
        }
    }

    fn grants(&self) -> Vec<Grant<'_>> {
        let mut out = Vec::new();
        // the same few roles are bound again and again
        let mut cache: HashMap<(&str, &str, Option<&str>), Vec<&PolicyRule>> = HashMap::new();
        let cluster = self
            .cluster_bindings
            .iter()
            .map(|b| (&b.metadata, None, &b.role_ref, &b.subjects));
        let local = self.bindings.iter().map(|b| {
            (
                &b.metadata,
                b.metadata.namespace.as_deref(),
                &b.role_ref,
                &b.subjects,
            )
        });
        for (meta, ns, role, subjects) in cluster.chain(local) {
            let key = (role.kind.as_str(), role.name.as_str(), ns);
            let rules = cache.entry(key).or_insert_with(|| self.rules(role, ns));
            for s in subjects.iter().flatten() {
                if let Some(who) = who(s, ns) {
                    out.push(Grant {
                        who,
                        ns,
                        binding: meta.name.as_deref().unwrap_or("?"),
                        role,
                        rules: rules.clone(),
                    });
                }
            }
        }
        out
    }
}

/// Every name a ServiceAccount answers to.
fn names_of(ns: &str, name: &str) -> [Who; 5] {
    let group = |g: &str| Who::Group { name: g.into() };
    [
        Who::ServiceAccount {
            namespace: ns.into(),
            name: name.into(),
        },
        Who::User {
            name: format!("system:serviceaccount:{ns}:{name}"),
        },
        group("system:serviceaccounts"),
        group(&format!("system:serviceaccounts:{ns}")),
        group("system:authenticated"),
    ]
}

// ---- matching one request ----------------------------------------------------------------------

/// What is asked: "may someone `verb` this `resource`".
#[derive(Debug, Clone, Default, Deserialize)]
pub struct Ask {
    pub verb: String,
    pub group: String,
    pub resource: String,
    /// `log` of `pods/log`, else empty.
    pub subresource: String,
    /// Empty: any object of the kind.
    pub name: String,
    /// Empty: everywhere.
    pub ns: String,
    pub namespaced: bool,
    /// A URL of the API server that is no resource (`/metrics`), instead of all the above.
    #[serde(default)]
    pub url: String,
}

fn has(list: &Option<Vec<String>>, x: &str) -> bool {
    list.iter().flatten().any(|v| v == "*" || v == x)
}

/// Whether a rule covers the verb and the resource; `Some(names)`: only for these objects.
fn covers<'a>(r: &'a PolicyRule, a: &Ask) -> Option<&'a [String]> {
    if !a.url.is_empty() {
        let urls = r.non_resource_urls.iter().flatten();
        let hit = urls.into_iter().any(|u| match u.strip_suffix('*') {
            Some(start) => a.url.starts_with(start),
            None => *u == a.url,
        });
        let verb = r.verbs.iter().any(|v| v == "*" || *v == a.verb);
        return (hit && verb).then_some(&[]);
    }
    let whole = if a.subresource.is_empty() {
        a.resource.clone()
    } else {
        format!("{}/{}", a.resource, a.subresource)
    };
    // `*` is every resource and subresource, `*/scale` that subresource of all; `pods/*` is nothing
    let any = format!("*/{}", a.subresource);
    let resource = has(&r.resources, &whole)
        || (!a.subresource.is_empty() && r.resources.iter().flatten().any(|x| *x == any));
    if !(r.verbs.iter().any(|v| v == "*" || *v == a.verb)
        && has(&r.api_groups, &a.group)
        && resource)
    {
        return None;
    }
    let names = r.resource_names.as_deref().unwrap_or(&[]);
    // these requests carry no object name, so a rule limited to names never allows them
    let nameless =
        matches!(a.verb.as_str(), "create" | "deletecollection") && a.subresource.is_empty();
    let excluded =
        !names.is_empty() && (nameless || (!a.name.is_empty() && !names.contains(&a.name)));
    (!excluded).then_some(if a.name.is_empty() { names } else { &[] })
}

/// One answer to "who can": a subject, and what gives it the right.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub struct Holder {
    /// Where: `None` is the whole cluster.
    pub scope: Option<String>,
    pub who: Who,
    pub role: String,
    pub binding: String,
    /// Not on every object, only on these.
    pub only: Vec<String>,
}

/// Everyone who may do what is asked, the whole cluster's first.
pub fn who_can(rbac: &Rbac, a: &Ask) -> Vec<Holder> {
    let mut out: Vec<Holder> = Vec::new();
    for g in rbac.grants() {
        // a RoleBinding gives nothing on a cluster-wide resource, nor in another namespace
        if let Some(ns) = g.ns {
            if !a.namespaced || (!a.ns.is_empty() && a.ns != ns) {
                continue;
            }
        }
        let hits: Vec<&[String]> = g.rules.iter().filter_map(|r| covers(r, a)).collect();
        if hits.is_empty() {
            continue;
        }
        // one rule without names is enough for all of them
        let mut only: Vec<String> = Vec::new();
        if hits.iter().all(|h| !h.is_empty()) {
            only = hits.concat();
            only.sort();
            only.dedup();
        }
        out.push(Holder {
            scope: g.ns.map(Into::into),
            who: g.who,
            role: format!("{} {}", g.role.kind, g.role.name),
            binding: g.binding.into(),
            only,
        });
    }
    out.sort();
    out.dedup();
    out
}

/// A role a ServiceAccount has, and through what.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Effective {
    pub scope: Option<String>,
    pub role: String,
    pub binding: String,
    /// The group (or user name) that gives it, when it is not bound to the account itself.
    pub through: Option<String>,
    pub rules: Vec<RuleOut>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct RuleOut {
    pub verbs: Vec<String>,
    /// `pods`, `deployments.apps`, `*` ; or URLs (`/healthz`).
    pub what: Vec<String>,
    pub only: Vec<String>,
    /// Reading Secrets, running code or giving oneself more rights.
    pub sensitive: Option<&'static str>,
}

/// Why a rule deserves a second look, in plain words.
fn sensitive(r: &PolicyRule) -> Option<&'static str> {
    let verb = |vs: &[&str]| r.verbs.iter().any(|v| v == "*" || vs.contains(&v.as_str()));
    let core = |res: &str| has(&r.api_groups, "") && has(&r.resources, res);
    let rbac =
        |res: &str| has(&r.api_groups, "rbac.authorization.k8s.io") && has(&r.resources, res);
    if verb(&[]) && has(&r.api_groups, "*") && has(&r.resources, "*") {
        return Some("all rights");
    }
    if (verb(&["escalate"]) || verb(&["bind"])) && (rbac("roles") || rbac("clusterroles")) {
        return Some("can give itself other rights");
    }
    if verb(&["impersonate"]) && (core("users") || core("groups") || core("serviceaccounts")) {
        return Some("can act as someone else");
    }
    if verb(&["get", "list", "watch"]) && core("secrets") {
        return Some("reads Secrets");
    }
    if verb(&["create", "get"]) && (core("pods/exec") || core("pods/attach")) {
        return Some("runs commands in pods");
    }
    if verb(&["create"]) && core("serviceaccounts/token") {
        return Some("creates service account tokens");
    }
    None
}

fn rule_out(r: &PolicyRule) -> RuleOut {
    let list = |l: &Option<Vec<String>>| l.clone().unwrap_or_default();
    let mut what = list(&r.non_resource_urls);
    for url in what.iter_mut().filter(|u| *u == "*") {
        *url = "any URL".into(); // or it reads like "all resources"
    }
    for res in r.resources.iter().flatten() {
        for g in r.api_groups.iter().flatten() {
            what.push(if g.is_empty() || (g == "*" && res == "*") {
                res.clone()
            } else {
                format!("{res}.{g}")
            });
        }
    }
    RuleOut {
        verbs: r.verbs.clone(),
        what,
        only: list(&r.resource_names),
        sensitive: sensitive(r),
    }
}

/// Every role a ServiceAccount has, its own first, then those of its groups.
pub fn effective(rbac: &Rbac, ns: &str, name: &str) -> Vec<Effective> {
    roles_of(rbac, &names_of(ns, name))
}

/// Every role given to one of these names.
pub fn roles_of(rbac: &Rbac, me: &[Who]) -> Vec<Effective> {
    let mut out = Vec::new();
    for g in rbac.grants() {
        if !me.contains(&g.who) {
            continue;
        }
        let rules = g
            .rules
            .iter()
            // URLs are cluster-wide: a RoleBinding gives none
            .filter(|r| g.ns.is_none() || r.resources.iter().flatten().next().is_some())
            .map(|r| rule_out(r))
            .collect();
        out.push(Effective {
            scope: g.ns.map(Into::into),
            role: format!("{} {}", g.role.kind, g.role.name),
            binding: g.binding.into(),
            through: match &g.who {
                Who::Group { name } | Who::User { name } => Some(name.clone()),
                Who::ServiceAccount { .. } => None,
            },
            rules,
        });
    }
    out.sort_by(|a, b| {
        (&a.through, &a.scope, &a.role, &a.binding)
            .cmp(&(&b.through, &b.scope, &b.role, &b.binding))
    });
    out
}

// ---- requests ----------------------------------------------------------------------------------

async fn all<K>(api: Api<K>) -> Result<Vec<K>, Response>
where
    K: Resource + Clone + serde::de::DeserializeOwned + std::fmt::Debug,
    K::DynamicType: Default,
{
    let kind = K::kind(&K::DynamicType::default()).to_string();
    match tokio::time::timeout(API_TIMEOUT, api.list(&ListParams::default())).await {
        Err(_) => Err(failure(
            StatusCode::GATEWAY_TIMEOUT,
            &anyhow::anyhow!("timed out after 15 s"),
        )),
        Ok(Ok(l)) => Ok(l.items),
        Ok(Err(kube::Error::Api(st))) if st.code == 403 => Err(plain(
            StatusCode::FORBIDDEN,
            &format!(
                "Access denied: list {kind}. Without all the roles, the answer would be wrong."
            ),
            &st.message,
        )),
        Ok(Err(e)) => Err(failure(StatusCode::BAD_GATEWAY, &e.into())),
    }
}

async fn load(state: &AppState, ctx: &str) -> Result<Rbac, Response> {
    let c = client(state, ctx).await?;
    let (roles, cluster_roles, bindings, cluster_bindings) = tokio::try_join!(
        all(Api::<Role>::all(c.clone())),
        all(Api::<ClusterRole>::all(c.clone())),
        all(Api::<RoleBinding>::all(c.clone())),
        all(Api::<ClusterRoleBinding>::all(c)),
    )?;
    Ok(Rbac {
        roles,
        cluster_roles,
        bindings,
        cluster_bindings,
    })
}

async fn client(state: &AppState, ctx: &str) -> Result<kube::Client, Response> {
    state
        .kube
        .client(ctx)
        .await
        .map_err(|e| failure(StatusCode::BAD_GATEWAY, &e))
}

#[derive(Deserialize)]
pub struct AskQuery {
    ctx: String,
    verb: String,
    /// As typed: `pods`, `deploy`, `pods/exec`, `certificates.cert-manager.io`.
    res: String,
    #[serde(default)]
    ns: String,
    #[serde(default)]
    name: String,
}

/// The question, its resource resolved by the cluster's own list. One it doesn't list (a virtual
/// resource such as `serviceaccounts/token`'s, a CRD gone) is taken as typed; the answer says so.
async fn ask(state: &AppState, q: &AskQuery) -> Result<(Ask, bool), Response> {
    known_ctx(state, &q.ctx)?;
    let word = |what: &str, v: &str| {
        let ok = !v.is_empty()
            && v.len() <= 253
            && v.chars()
                .all(|c| c.is_ascii_alphanumeric() || "-._*/:".contains(c));
        ok.then_some(())
            .ok_or_else(|| bad_request(format!("Invalid {what}: {v:?}")).into_response())
    };
    word("verb", &q.verb)?;
    word("resource", &q.res)?;
    if !q.ns.is_empty() {
        valid_label("Namespace", &q.ns)?;
    }
    if !q.name.is_empty() {
        valid_name(&q.name)?;
    }
    if q.res.starts_with('/') {
        let ask = Ask {
            verb: q.verb.to_lowercase(),
            url: q.res.clone(),
            ..Default::default()
        };
        return Ok((ask, true));
    }
    let (main, sub) = q.res.split_once('/').unwrap_or((&q.res, ""));
    // `v1/pods` and `apps/v1/deployments`: ids of this API, as the views have them
    let list = state
        .kube
        .resources(&q.ctx, false)
        .await
        .map_err(|e| failure(StatusCode::BAD_GATEWAY, &e))?;
    let by_id = list.iter().find(|r| r.id == q.res).map(|r| (r, ""));
    let hit = by_id.or_else(|| discovery::find(&list, main).map(|r| (r, sub)));
    let (group, resource, sub, namespaced) = match hit {
        Some((r, sub)) => (r.group.clone(), r.plural.clone(), sub, r.namespaced),
        None => {
            let (r, g) = main.split_once('.').unwrap_or((main, ""));
            (g.into(), r.to_lowercase(), sub, true)
        }
    };
    let ask = Ask {
        verb: q.verb.to_lowercase(),
        // the API server puts a request on a namespace in that namespace
        namespaced: namespaced || (group.is_empty() && resource == "namespaces"),
        group,
        resource,
        subresource: sub.into(),
        name: q.name.clone(),
        ns: q.ns.clone(),
        url: String::new(),
    };
    Ok((ask, hit.is_some()))
}

/// Kubernetes' own verbs. Another may still be right (an aggregated API can have its own): said, not
/// refused, so that "nobody can" is not read from a typing mistake.
fn known_verb(a: &Ask) -> bool {
    const RESOURCE: [&str; 14] = [
        "get",
        "list",
        "watch",
        "create",
        "update",
        "patch",
        "delete",
        "deletecollection",
        "use",
        "bind",
        "escalate",
        "impersonate",
        "approve",
        "sign",
    ];
    const URL: [&str; 7] = ["get", "head", "options", "post", "put", "patch", "delete"];
    let v = a.verb.as_str();
    v == "*"
        || if a.url.is_empty() {
            RESOURCE.contains(&v)
        } else {
            URL.contains(&v)
        }
}

fn asked(a: &Ask) -> String {
    if !a.url.is_empty() {
        return a.url.clone();
    }
    let mut s = a.resource.clone();
    if !a.subresource.is_empty() {
        s = format!("{s}/{}", a.subresource);
    }
    if !a.group.is_empty() {
        s = format!("{s} ({})", a.group);
    }
    s
}

pub async fn who_can_route(
    State(state): State<AppState>,
    Query(q): Query<AskQuery>,
) -> Result<Json<Value>, Response> {
    let (a, known) = ask(&state, &q).await?;
    let rbac = load(&state, &q.ctx).await?;
    Ok(Json(
        json!({"holders": who_can(&rbac, &a), "asked": asked(&a), "known": known, "verb": a.verb, "known_verb": known_verb(&a)}),
    ))
}

/// Whether the user may, as the cluster itself answers (every authorizer counts).
pub async fn can_i(
    State(state): State<AppState>,
    Query(q): Query<AskQuery>,
) -> Result<Json<Value>, Response> {
    let (a, known) = ask(&state, &q).await?;
    let some = |s: &str| (!s.is_empty()).then(|| s.to_string());
    let url = (!a.url.is_empty()).then(|| NonResourceAttributes {
        path: some(&a.url),
        verb: some(&a.verb),
    });
    let review = SelfSubjectAccessReview {
        spec: SelfSubjectAccessReviewSpec {
            resource_attributes: url.is_none().then(|| ResourceAttributes {
                verb: some(&a.verb),
                group: some(&a.group),
                resource: some(&a.resource),
                subresource: some(&a.subresource),
                name: some(&a.name),
                namespace: some(&a.ns),
                ..Default::default()
            }),
            non_resource_attributes: url,
        },
        ..Default::default()
    };
    let api: Api<SelfSubjectAccessReview> = Api::all(client(&state, &q.ctx).await?);
    let st = review_of(api, &review).await?.status.unwrap_or_default();
    Ok(Json(json!({
        "allowed": st.allowed, "reason": st.reason, "error": st.evaluation_error,
        "asked": asked(&a), "known": known,
    })))
}

/// A review is a question sent as an object: nothing is stored in the cluster.
async fn review_of<K>(api: Api<K>, k: &K) -> Result<K, Response>
where
    K: Clone + serde::de::DeserializeOwned + Serialize + std::fmt::Debug,
{
    tokio::time::timeout(API_TIMEOUT, api.create(&PostParams::default(), k))
        .await
        .map_err(|_| {
            failure(
                StatusCode::GATEWAY_TIMEOUT,
                &anyhow::anyhow!("timed out after 15 s"),
            )
        })?
        .map_err(|e| failure(StatusCode::BAD_GATEWAY, &e.into()))
}

#[derive(Deserialize)]
pub struct RulesQuery {
    ctx: String,
    ns: String,
}

/// All the user may do in a namespace, as the cluster lists it.
pub async fn my_rules(
    State(state): State<AppState>,
    Query(q): Query<RulesQuery>,
) -> Result<Json<Value>, Response> {
    known_ctx(&state, &q.ctx)?;
    valid_label("Namespace", &q.ns)?;
    let review = SelfSubjectRulesReview {
        spec: SelfSubjectRulesReviewSpec {
            namespace: Some(q.ns.clone()),
        },
        ..Default::default()
    };
    let api: Api<SelfSubjectRulesReview> = Api::all(client(&state, &q.ctx).await?);
    let st = review_of(api, &review).await?.status.unwrap_or_default();
    let mut rules: Vec<RuleOut> = Vec::new();
    for r in st.resource_rules {
        let r = rule_out(&PolicyRule {
            api_groups: r.api_groups,
            resources: r.resources,
            verbs: r.verbs,
            resource_names: r.resource_names,
            non_resource_urls: None,
        });
        if !rules.contains(&r) {
            rules.push(r);
        }
    }
    // an authorizer that can't list its rules (a cloud's IAM) makes the list partial
    Ok(Json(
        json!({"rules": rules, "incomplete": st.incomplete, "error": st.evaluation_error}),
    ))
}

#[derive(Deserialize)]
pub struct AccountQuery {
    ctx: String,
    #[serde(default)]
    ns: String,
    name: String,
    /// "user" or "group", as the certificate or the identity provider says them; else a ServiceAccount.
    #[serde(default)]
    kind: String,
}

pub async fn account(
    State(state): State<AppState>,
    Query(q): Query<AccountQuery>,
) -> Result<Json<Value>, Response> {
    known_ctx(&state, &q.ctx)?;
    let named = || Who::Group {
        name: q.name.clone(),
    };
    let me = match q.kind.as_str() {
        "user" | "group" if q.name.trim().is_empty() || q.name.len() > 512 => {
            return Err(bad_request("Type a name".into()).into_response())
        }
        // the groups a user belongs to are known at sign-in only: all but the common one are asked by name
        "user" => vec![
            Who::User {
                name: q.name.clone(),
            },
            Who::Group {
                name: "system:authenticated".into(),
            },
        ],
        "group" => vec![named()],
        _ => {
            valid_label("Namespace", &q.ns)?;
            valid_subdomain("ServiceAccount", &q.name)?;
            names_of(&q.ns, &q.name).into()
        }
    };
    let rbac = load(&state, &q.ctx).await?;
    Ok(Json(json!({ "grants": roles_of(&rbac, &me) })))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rbac(yaml: &str) -> Rbac {
        let mut r = Rbac::default();
        for d in yaml.split("---\n") {
            let v: Value = serde_yaml::from_str(d).unwrap();
            let k = v["kind"].as_str().unwrap().to_string();
            match k.as_str() {
                "Role" => r.roles.push(serde_json::from_value(v).unwrap()),
                "ClusterRole" => r.cluster_roles.push(serde_json::from_value(v).unwrap()),
                "RoleBinding" => r.bindings.push(serde_json::from_value(v).unwrap()),
                _ => r.cluster_bindings.push(serde_json::from_value(v).unwrap()),
            }
        }
        r
    }
    fn role(kind: &str, meta: &str, rules: &str) -> String {
        format!("kind: {kind}\nmetadata: {meta}\nrules: {rules}\n")
    }
    fn bind(ns: Option<&str>, name: &str, role: &str, subject: &str) -> String {
        let (k, meta) = match ns {
            Some(ns) => ("RoleBinding", format!("{{name: {name}, namespace: {ns}}}")),
            None => ("ClusterRoleBinding", format!("{{name: {name}}}")),
        };
        let (rk, rn) = role.split_once('/').unwrap();
        format!("kind: {k}\nmetadata: {meta}\nroleRef: {{apiGroup: rbac.authorization.k8s.io, kind: {rk}, name: {rn}}}\nsubjects: [{subject}]\n")
    }
    fn ask(verb: &str, group: &str, res: &str, ns: &str) -> Ask {
        let (resource, sub) = res.split_once('/').unwrap_or((res, ""));
        Ask {
            verb: verb.into(),
            group: group.into(),
            resource: resource.into(),
            subresource: sub.into(),
            ns: ns.into(),
            namespaced: true,
            ..Default::default()
        }
    }
    #[test]
    fn a_url_of_the_api_server_is_asked_by_its_own_rules() {
        let r = rbac(&[
            "kind: ClusterRole\nmetadata: {name: m}\nrules: [{nonResourceURLs: [/metrics, /logs/*], verbs: [get]}]\n".to_string(),
            role("ClusterRole", "{name: all}", "[{apiGroups: ['*'], resources: ['*'], verbs: ['*']}]"),
            bind(None, "prom", "ClusterRole/m", "{kind: User, name: p}"),
            bind(Some("a"), "local", "ClusterRole/m", "{kind: User, name: q}"),
            bind(None, "wide", "ClusterRole/all", "{kind: User, name: w}"),
        ].join("---\n"));
        let url = |verb: &str, u: &str| Ask {
            verb: verb.into(),
            url: u.into(),
            ..Default::default()
        };
        assert_eq!(
            who(&r, &url("get", "/metrics")),
            ["prom"],
            "not a resource's `*`, nor in a namespace"
        );
        assert_eq!(who(&r, &url("get", "/logs/x")), ["prom"]);
        assert!(
            who(&r, &url("get", "/metrics/x")).is_empty()
                && who(&r, &url("post", "/metrics")).is_empty()
        );
        assert!(known_verb(&url("get", "/x")) && !known_verb(&url("list", "/x")));
        assert!(
            known_verb(&ask("list", "", "pods", "")) && !known_verb(&ask("gte", "", "pods", ""))
        );
    }

    /// binding names of the holders
    fn who(r: &Rbac, a: &Ask) -> Vec<String> {
        who_can(r, a).into_iter().map(|h| h.binding).collect()
    }
    fn one(rules: &str) -> Rbac {
        rbac(
            &[
                role("ClusterRole", "{name: r}", rules),
                bind(None, "b", "ClusterRole/r", "{kind: User, name: u}"),
            ]
            .join("---\n"),
        )
    }

    #[test]
    fn verbs_groups_and_resources_match_with_wildcards() {
        let r = one("[{apiGroups: [apps], resources: [deployments], verbs: [get]}]");
        assert_eq!(who(&r, &ask("get", "apps", "deployments", "")), ["b"]);
        for (v, g, res) in [
            ("list", "apps", "deployments"),
            ("get", "", "deployments"),
            ("get", "apps", "daemonsets"),
            ("get", "apps", "deployments/scale"),
        ] {
            assert!(who(&r, &ask(v, g, res, "")).is_empty(), "{v} {g} {res}");
        }
        let all = one("[{apiGroups: ['*'], resources: ['*'], verbs: ['*']}]");
        assert_eq!(
            who(&all, &ask("delete", "x.io", "things/status", "")),
            ["b"]
        );
        // asking for `*` is asking for everything: only a `*` rule gives it
        assert!(who(&r, &ask("*", "apps", "deployments", "")).is_empty());
        assert_eq!(who(&all, &ask("*", "apps", "deployments", "")), ["b"]);
    }

    #[test]
    fn a_subresource_is_a_right_of_its_own() {
        let r = one("[{apiGroups: [''], resources: [pods, '*/scale', 'nodes/*'], verbs: [get]}]");
        assert_eq!(who(&r, &ask("get", "", "pods", "")), ["b"]);
        assert!(who(&r, &ask("get", "", "pods/exec", "")).is_empty());
        assert_eq!(
            who(&r, &ask("get", "", "replicationcontrollers/scale", "")),
            ["b"]
        );
        assert!(
            who(&r, &ask("get", "", "nodes/proxy", "")).is_empty(),
            "nodes/* is no wildcard for the API server"
        );
    }

    #[test]
    fn resource_names_limit_the_right_to_these_objects() {
        let r = one("[{apiGroups: [''], resources: [secrets], resourceNames: [a, b], verbs: [get, create]}]");
        let mut a = ask("get", "", "secrets", "");
        assert_eq!(who_can(&r, &a)[0].only, ["a", "b"]);
        a.name = "a".into();
        assert_eq!(
            who_can(&r, &a)[0].only,
            [] as [&str; 0],
            "asked for that very object"
        );
        a.name = "c".into();
        assert!(who_can(&r, &a).is_empty());
        assert!(
            who(&r, &ask("create", "", "secrets", "")).is_empty(),
            "a creation has no name yet"
        );
        let both = one("[{apiGroups: [''], resources: [secrets], resourceNames: [a], verbs: [get]}, {apiGroups: [''], resources: [secrets], verbs: [get]}]");
        assert!(who_can(&both, &ask("get", "", "secrets", ""))[0]
            .only
            .is_empty());
    }

    #[test]
    fn a_role_binding_stays_in_its_namespace_even_with_a_cluster_role() {
        let r = rbac(
            &[
                role(
                    "ClusterRole",
                    "{name: view}",
                    "[{apiGroups: [''], resources: [pods, nodes], verbs: [get]}]",
                ),
                role(
                    "Role",
                    "{name: view, namespace: a}",
                    "[{apiGroups: [''], resources: [configmaps], verbs: [get]}]",
                ),
                bind(
                    Some("a"),
                    "in-a",
                    "ClusterRole/view",
                    "{kind: Group, name: devs}",
                ),
                bind(
                    Some("a"),
                    "role-a",
                    "Role/view",
                    "{kind: Group, name: devs}",
                ),
                bind(
                    Some("b"),
                    "role-b",
                    "Role/view",
                    "{kind: Group, name: devs}",
                ),
                bind(None, "nowhere", "Role/view", "{kind: Group, name: devs}"),
                bind(
                    None,
                    "gone",
                    "ClusterRole/gone",
                    "{kind: Group, name: devs}",
                ),
            ]
            .join("---\n"),
        );
        assert_eq!(who(&r, &ask("get", "", "pods", "a")), ["in-a"]);
        assert!(who(&r, &ask("get", "", "pods", "b")).is_empty());
        assert_eq!(
            who_can(&r, &ask("get", "", "pods", ""))[0].scope.as_deref(),
            Some("a")
        );
        let mut nodes = ask("get", "", "nodes", "");
        nodes.namespaced = false;
        assert!(
            who(&r, &nodes).is_empty(),
            "a cluster-wide resource needs a ClusterRoleBinding"
        );
        // namespace b has no Role `view` of its own
        assert_eq!(who(&r, &ask("get", "", "configmaps", "")), ["role-a"]);
    }

    #[test]
    fn an_aggregated_role_has_the_rules_of_those_it_selects() {
        let r = rbac(&[
            "kind: ClusterRole\nmetadata: {name: admin}\naggregationRule: {clusterRoleSelectors: [{matchLabels: {to-admin: 'true'}}, {matchExpressions: [{key: extra, operator: Exists}]}]}\nrules: []\n".to_string(),
            role("ClusterRole", "{name: x, labels: {to-admin: 'true'}}", "[{apiGroups: [x.io], resources: [things], verbs: [get]}]"),
            role("ClusterRole", "{name: y, labels: {extra: ''}}", "[{apiGroups: [y.io], resources: [things], verbs: [get]}]"),
            role("ClusterRole", "{name: z}", "[{apiGroups: [z.io], resources: [things], verbs: [get]}]"),
            // selects itself: no endless loop
            "kind: ClusterRole\nmetadata: {name: loop, labels: {extra: ''}}\naggregationRule: {clusterRoleSelectors: [{matchLabels: {extra: ''}}]}\n".to_string(),
            bind(None, "b", "ClusterRole/admin", "{kind: User, name: u}"),
        ].join("---\n"));
        assert_eq!(who(&r, &ask("get", "x.io", "things", "")), ["b"]);
        assert_eq!(who(&r, &ask("get", "y.io", "things", "")), ["b"]);
        assert!(who(&r, &ask("get", "z.io", "things", "")).is_empty());
    }

    #[test]
    fn an_account_has_its_own_roles_and_its_groups() {
        let get = |g: &str| format!("[{{apiGroups: [{g}], resources: [things], verbs: [get]}}]");
        let r = rbac(
            &[
                role("ClusterRole", "{name: r}", &get("r.io")),
                role(
                    "ClusterRole",
                    "{name: urls}",
                    "[{nonResourceURLs: [/healthz], verbs: [get]}]",
                ),
                bind(
                    None,
                    "direct",
                    "ClusterRole/r",
                    "{kind: ServiceAccount, name: bot, namespace: shop}",
                ),
                bind(
                    Some("shop"),
                    "implicit",
                    "ClusterRole/r",
                    "{kind: ServiceAccount, name: bot}",
                ),
                bind(
                    Some("other"),
                    "not-me",
                    "ClusterRole/r",
                    "{kind: ServiceAccount, name: bot}",
                ),
                bind(
                    None,
                    "as-user",
                    "ClusterRole/r",
                    "{kind: User, name: 'system:serviceaccount:shop:bot'}",
                ),
                bind(
                    None,
                    "every-sa",
                    "ClusterRole/r",
                    "{kind: Group, name: 'system:serviceaccounts'}",
                ),
                bind(
                    None,
                    "shop-sa",
                    "ClusterRole/r",
                    "{kind: Group, name: 'system:serviceaccounts:shop'}",
                ),
                bind(
                    None,
                    "other-sa",
                    "ClusterRole/r",
                    "{kind: Group, name: 'system:serviceaccounts:other'}",
                ),
                bind(
                    None,
                    "all",
                    "ClusterRole/urls",
                    "{kind: Group, name: 'system:authenticated'}",
                ),
                bind(
                    Some("shop"),
                    "local-urls",
                    "ClusterRole/urls",
                    "{kind: Group, name: 'system:authenticated'}",
                ),
                bind(
                    None,
                    "anonymous",
                    "ClusterRole/r",
                    "{kind: Group, name: 'system:unauthenticated'}",
                ),
            ]
            .join("---\n"),
        );
        let e = effective(&r, "shop", "bot");
        let names: HashSet<&str> = e.iter().map(|x| x.binding.as_str()).collect();
        assert_eq!(
            names,
            HashSet::from([
                "direct",
                "implicit",
                "as-user",
                "every-sa",
                "shop-sa",
                "all",
                "local-urls"
            ])
        );
        assert_eq!(e[0].binding, "direct");
        assert_eq!(e[0].through, None);
        let at = |n: &str| e.iter().find(|x| x.binding == n).unwrap();
        assert_eq!(at("implicit").scope.as_deref(), Some("shop"));
        assert_eq!(at("all").rules[0].what, ["/healthz"]);
        assert!(
            at("local-urls").rules.is_empty(),
            "a RoleBinding gives no URL"
        );
        assert_eq!(at("direct").rules[0].what, ["things.r.io"]);
    }

    #[test]
    fn dangerous_rules_say_why() {
        let s = |y: &str| sensitive(&serde_yaml::from_str(y).unwrap());
        assert_eq!(
            s("{apiGroups: ['*'], resources: ['*'], verbs: ['*']}"),
            Some("all rights")
        );
        assert_eq!(
            s("{apiGroups: [''], resources: [secrets], verbs: [list]}"),
            Some("reads Secrets")
        );
        assert_eq!(
            s("{apiGroups: [''], resources: ['*'], verbs: [get]}"),
            Some("reads Secrets")
        );
        assert_eq!(
            s("{apiGroups: [''], resources: [secrets], verbs: [create]}"),
            None
        );
        assert_eq!(
            s("{apiGroups: [''], resources: [pods/exec], verbs: [create]}"),
            Some("runs commands in pods")
        );
        assert_eq!(s("{apiGroups: [rbac.authorization.k8s.io], resources: [clusterroles], verbs: [bind]}"), Some("can give itself other rights"));
        assert_eq!(
            s("{apiGroups: [''], resources: [pods], verbs: [get]}"),
            None
        );
        let urls: PolicyRule =
            serde_yaml::from_str("{nonResourceURLs: ['*'], verbs: ['*']}").unwrap();
        assert_eq!(rule_out(&urls).what, ["any URL"]);
    }
}
