//! API discovery: every listable and watchable resource of a cluster, CRDs
//! included. Built from the raw API resource lists because kube's `Discovery`
//! drops `shortNames`, which `find` needs (`po`, `deploy`).

use anyhow::Result;
use k8s_openapi::apimachinery::pkg::apis::meta::v1::APIResourceList;
use serde::Serialize;

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct ResourceInfo {
    /// `v1/pods` for the core group, `apps/v1/deployments` otherwise.
    pub id: String,
    /// Empty for the core group.
    pub group: String,
    pub version: String,
    pub kind: String,
    pub plural: String,
    pub namespaced: bool,
    pub verbs: Vec<String>,
    pub short_names: Vec<String>,
    /// It has replicas to change (the `scale` subresource).
    pub scalable: bool,
}

impl ResourceInfo {
    /// For `kube::api::Api::all_with` / `namespaced_with`.
    pub fn api_resource(&self) -> kube::discovery::ApiResource {
        let api_version = if self.group.is_empty() {
            self.version.clone()
        } else {
            format!("{}/{}", self.group, self.version)
        };
        kube::discovery::ApiResource {
            group: self.group.clone(),
            version: self.version.clone(),
            api_version,
            kind: self.kind.clone(),
            plural: self.plural.clone(),
        }
    }
}

/// Turn one `APIResourceList` into entries: skip subresources (`pods/log`) and
/// anything that cannot both `list` and `watch`.
pub fn from_resource_list(group: &str, version: &str, list: &APIResourceList) -> Vec<ResourceInfo> {
    list.resources
        .iter()
        .filter(|r| !r.name.contains('/'))
        .filter(|r| r.verbs.iter().any(|v| v == "list") && r.verbs.iter().any(|v| v == "watch"))
        .map(|r| ResourceInfo {
            id: if group.is_empty() {
                format!("{version}/{}", r.name)
            } else {
                format!("{group}/{version}/{}", r.name)
            },
            group: group.to_string(),
            version: version.to_string(),
            kind: r.kind.clone(),
            plural: r.name.clone(),
            namespaced: r.namespaced,
            verbs: r.verbs.clone(),
            short_names: r.short_names.clone().unwrap_or_default(),
            scalable: {
                let scale = format!("{}/scale", r.name);
                list.resources.iter().any(|s| s.name == scale)
            },
        })
        .collect()
}

/// Query the cluster: core group plus the preferred version of every API group.
/// Core group sorts first so `find` prefers it on ambiguous names (`events`).
pub async fn list(client: &kube::Client) -> Result<Vec<ResourceInfo>> {
    let core = client.list_core_api_versions().await?;
    let groups = client.list_api_groups().await?;

    let mut targets: Vec<(String, String)> = Vec::new();
    if let Some(v) = core
        .versions
        .iter()
        .find(|v| *v == "v1")
        .or(core.versions.first())
    {
        targets.push((String::new(), v.clone()));
    }
    for g in &groups.groups {
        let ver = g
            .preferred_version
            .as_ref()
            .or(g.versions.first())
            .map(|v| v.version.clone());
        if let Some(ver) = ver {
            targets.push((g.name.clone(), ver));
        }
    }

    let fetched = futures::future::join_all(targets.iter().map(|(group, ver)| async move {
        let res = if group.is_empty() {
            client.list_core_api_resources(ver).await
        } else {
            client
                .list_api_group_resources(&format!("{group}/{ver}"))
                .await
        };
        (group, ver, res)
    }))
    .await;

    let mut out = Vec::new();
    for (group, ver, res) in fetched {
        match res {
            Ok(l) => out.extend(from_resource_list(group, ver, &l)),
            // An aggregated API that is down (metrics-server...) must not hide the rest.
            Err(e) if !group.is_empty() => {
                tracing::warn!(group = %group, error = %e, "discovery: group skipped")
            }
            Err(e) => return Err(e.into()),
        }
    }
    out.sort_by(|a, b| {
        (!a.group.is_empty(), &a.group, &a.plural).cmp(&(!b.group.is_empty(), &b.group, &b.plural))
    });
    Ok(out)
}

/// One kind of an API group, asked directly: `None` only when the cluster says it has none.
/// (`list` skips a group that fails to answer, which must not pass for an absent one.)
pub async fn find_kind(
    client: &kube::Client,
    group: &str,
    kind: &str,
) -> Result<Option<ResourceInfo>> {
    let groups = client.list_api_groups().await?;
    let Some(g) = groups.groups.iter().find(|g| g.name == group) else {
        return Ok(None);
    };
    let Some(v) = g.preferred_version.as_ref().or(g.versions.first()) else {
        return Ok(None);
    };
    let l = client
        .list_api_group_resources(&format!("{group}/{}", v.version))
        .await?;
    Ok(from_resource_list(group, &v.version, &l)
        .into_iter()
        .find(|r| r.kind == kind))
}

/// Resolve `po`, `pods`, `Pod`, `deploy`, `certificates.cert-manager.io` or a
/// full id. Exact id / `plural.group` / plural / kind win over short names.
pub fn find<'a>(list: &'a [ResourceInfo], query: &str) -> Option<&'a ResourceInfo> {
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        return None;
    }
    list.iter()
        .find(|r| r.id.to_lowercase() == q)
        .or_else(|| {
            list.iter()
                .find(|r| !r.group.is_empty() && format!("{}.{}", r.plural, r.group) == q)
        })
        .or_else(|| {
            list.iter()
                .find(|r| r.plural == q || r.kind.to_lowercase() == q)
        })
        .or_else(|| {
            list.iter()
                .find(|r| r.short_names.iter().any(|s| s.to_lowercase() == q))
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_group_that_fails_to_answer_is_an_error_not_an_absent_kind() {
        use axum::{http::StatusCode, routing::get, Json, Router};
        let v = |g: &str| serde_json::json!({"groupVersion": format!("{g}/v1"), "version": "v1"});
        let group =
            |g: &str| serde_json::json!({"name": g, "versions": [v(g)], "preferredVersion": v(g)});
        let groups = serde_json::json!({"kind": "APIGroupList", "groups": [group("up.io"), group("down.io")]});
        let up = serde_json::json!({"kind": "APIResourceList", "groupVersion": "up.io/v1", "resources": [
            {"name": "things", "singularName": "", "namespaced": true, "kind": "Thing", "verbs": ["get", "list", "watch"]}]});
        let app = Router::new()
            .route("/apis", get(move || async move { Json(groups) }))
            .route("/apis/up.io/v1", get(move || async move { Json(up) }))
            .route(
                "/apis/down.io/v1",
                get(|| async { StatusCode::INTERNAL_SERVER_ERROR }),
            );
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", l.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(l, app).await });
        let c = kube::Client::try_from(kube::Config::new(url.parse().unwrap())).unwrap();
        assert_eq!(
            find_kind(&c, "up.io", "Thing")
                .await
                .unwrap()
                .unwrap()
                .plural,
            "things"
        );
        assert!(find_kind(&c, "up.io", "Other").await.unwrap().is_none());
        assert!(find_kind(&c, "none.io", "Thing").await.unwrap().is_none());
        assert!(find_kind(&c, "down.io", "Thing").await.is_err());
    }

    fn ri(group: &str, version: &str, kind: &str, plural: &str, short: &[&str]) -> ResourceInfo {
        ResourceInfo {
            id: if group.is_empty() {
                format!("{version}/{plural}")
            } else {
                format!("{group}/{version}/{plural}")
            },
            group: group.into(),
            version: version.into(),
            kind: kind.into(),
            plural: plural.into(),
            namespaced: true,
            verbs: vec!["list".into(), "watch".into()],
            short_names: short.iter().map(|s| s.to_string()).collect(),
            scalable: false,
        }
    }

    fn fixture() -> Vec<ResourceInfo> {
        vec![
            ri("", "v1", "Pod", "pods", &["po"]),
            ri("", "v1", "Event", "events", &["ev"]),
            ri("apps", "v1", "Deployment", "deployments", &["deploy"]),
            ri(
                "cert-manager.io",
                "v1",
                "Certificate",
                "certificates",
                &["cert", "certs"],
            ),
            ri("events.k8s.io", "v1", "Event", "events", &[]),
        ]
    }

    #[test]
    fn find_resolves_names() {
        let l = fixture();
        let id = |q: &str| find(&l, q).map(|r| r.id.as_str());
        assert_eq!(id("po"), Some("v1/pods"));
        assert_eq!(id("pods"), Some("v1/pods"));
        assert_eq!(id("Pod"), Some("v1/pods"));
        assert_eq!(id("PODS"), Some("v1/pods"));
        assert_eq!(id("deploy"), Some("apps/v1/deployments"));
        assert_eq!(id("apps/v1/deployments"), Some("apps/v1/deployments"));
        assert_eq!(
            id("certificates.cert-manager.io"),
            Some("cert-manager.io/v1/certificates")
        );
        assert_eq!(id("cert"), Some("cert-manager.io/v1/certificates"));
        assert_eq!(id("events"), Some("v1/events"));
        assert_eq!(id("events.events.k8s.io"), Some("events.k8s.io/v1/events"));
        assert_eq!(id("nope"), None);
        assert_eq!(id(""), None);
    }

    #[test]
    fn plural_beats_short_name_of_other_group() {
        let mut l = fixture();
        l.push(ri("x.io", "v1", "Thing", "things", &["pods"]));
        assert_eq!(find(&l, "pods").unwrap().id, "v1/pods");
    }

    #[test]
    fn list_filters_subresources_and_verbs() {
        let l: APIResourceList = serde_json::from_value(serde_json::json!({
            "groupVersion": "v1",
            "resources": [
                {"name":"pods","singularName":"","namespaced":true,"kind":"Pod","verbs":["list","watch","get"],"shortNames":["po"]},
                {"name":"pods/log","singularName":"","namespaced":true,"kind":"Pod","verbs":["get"]},
                {"name":"bindings","singularName":"","namespaced":true,"kind":"Binding","verbs":["create"]},
                {"name":"nodes","singularName":"","namespaced":false,"kind":"Node","verbs":["list","watch"]},
                {"name":"listonly","singularName":"","namespaced":false,"kind":"L","verbs":["list"]}
            ]
        }))
        .unwrap();
        let out = from_resource_list("", "v1", &l);
        let ids: Vec<_> = out.iter().map(|r| r.id.as_str()).collect();
        assert_eq!(ids, ["v1/pods", "v1/nodes"]);
        assert!(out[0].namespaced && !out[1].namespaced);
        assert_eq!(out[0].short_names, ["po"]);
        let ar = out[0].api_resource();
        assert_eq!(
            (ar.api_version.as_str(), ar.plural.as_str()),
            ("v1", "pods")
        );
        let g = from_resource_list("apps", "v1", &l);
        assert_eq!(g[0].id, "apps/v1/pods");
        assert_eq!(g[0].api_resource().api_version, "apps/v1");
    }
}
