//! HTTP router: bearer-token auth in front of `/v1/*`.

use std::sync::Arc;
use std::time::Duration;

use axum::{
    extract::{Query, Request, State},
    http::{header, StatusCode},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::{
    actions, admin, app_ops, brief,
    config::{Config, Live},
    containers, contexts, custom,
    discovery::ResourceInfo,
    eco, editor,
    forwards::{self, Forwards},
    helm, history, hygiene,
    kube::{classify, ClusterStatus, Kube},
    logs, many, metrics, nodes, objects, ops, plugins,
    policy::{resolve, Policy},
    pulse, rbac, scan, seal, settings, shell,
    tables::{self, rows, source::Source, ErrorKind, TableError, TableResponse, Tables},
    token::Token,
    triage::{AppsResponse, IncidentsResponse, Triage},
};

#[derive(Clone)]
pub struct AppState {
    pub token: Token,
    pub config: Arc<Live>,
    pub kube: Arc<Kube>,
    pub tables: Arc<Tables>,
    pub triage: Arc<Triage>,
    pub forwards: Arc<Forwards>,
}

impl AppState {
    /// The configuration as it is now: a request that reads it twice may see a change.
    pub fn config(&self) -> Arc<Config> {
        self.config.get()
    }
}

pub fn router(state: AppState) -> Router {
    Router::new()
        .route("/v1/health", get(health))
        .route("/v1/plugins", get(plugins::list))
        .route("/v1/plugins/page", get(plugins::page::page))
        .route("/v1/plugins/detail", get(plugins::page::detail))
        .route("/v1/plugins/act", post(plugins::act::act))
        .route("/v1/clusters", get(clusters))
        .route("/v1/resources", get(resources))
        .route("/v1/table", get(table))
        .route("/v1/incidents", get(incidents))
        .route("/v1/brief", get(brief::brief))
        .route("/v1/containers", get(containers::containers))
        .route("/v1/apps", get(applications))
        .route("/v1/history", get(history::list))
        .route("/v1/history/change", get(history::change))
        .route("/v1/history/compare", get(history::compare))
        .route("/v1/history/restore", get(history::restore))
        .route("/v1/history/drift", get(history::drift))
        .route("/v1/object", get(objects::object))
        .route("/v1/describe", get(objects::describe))
        .route("/v1/actions/delete", post(actions::delete))
        .route("/v1/actions/many", post(many::many))
        .route("/v1/files", post(many::files))
        .route("/v1/actions/terminal", post(actions::terminal))
        .route("/v1/actions/scale", post(ops::scale))
        .route("/v1/actions/restart", post(ops::restart))
        .route("/v1/actions/undo", post(ops::undo))
        .route("/v1/actions/editor", post(editor::argv))
        .route("/v1/actions/app-logs", post(app_ops::logs))
        .route("/v1/actions/app-restart", post(app_ops::restart))
        .route("/v1/actions/app-sync", post(app_ops::sync))
        .route(
            "/v1/actions/apply",
            // the text and its base: up to twice etcd's 1.5 MB, escaped
            post(ops::apply).layer(axum::extract::DefaultBodyLimit::max(16 << 20)),
        )
        .route("/v1/rollout", get(ops::history))
        .route("/v1/managed", get(ops::managed))
        .route("/v1/metrics", get(metrics::object))
        .route("/v1/nodes/taints", get(nodes::taints))
        .route("/v1/nodes/activity", get(nodes::activity))
        .route("/v1/nodes/drain-plan", get(nodes::plan))
        .route("/v1/actions/cordon", post(nodes::cordon))
        .route("/v1/actions/uncordon", post(nodes::uncordon))
        .route("/v1/actions/taint", post(nodes::taint))
        .route("/v1/actions/drain", post(nodes::drain))
        .route("/v1/actions/debug", post(nodes::debug))
        .route("/v1/drains/{id}", axum::routing::delete(nodes::stop))
        .route("/v1/forwards", get(forwards::list).post(forwards::create))
        .route("/v1/forwards/{id}", axum::routing::delete(forwards::remove))
        .merge(admin::routes())
        .merge(shell::routes())
        .merge(settings::routes())
        .route("/v1/helm/releases", get(helm::releases))
        .route("/v1/helm/history", get(helm::history))
        .route("/v1/helm/values", get(helm::values))
        .route("/v1/helm/manifest", get(helm::manifest))
        .route("/v1/helm/diff", get(helm::diff))
        .route("/v1/helm/leftovers", get(helm::leftovers_of))
        .route("/v1/helm/jobs/{id}", get(helm::job_of))
        .route("/v1/helm/repos", get(helm::repos))
        .route("/v1/helm/charts", get(helm::charts))
        .route("/v1/helm/rollback", post(helm::rollback))
        .route("/v1/helm/uninstall", post(helm::uninstall))
        .route("/v1/helm/upgrade", post(helm::upgrade))
        .route("/v1/rbac/can-i", get(rbac::can_i))
        .route("/v1/rbac/rules", get(rbac::my_rules))
        .route("/v1/rbac/account", get(rbac::account))
        .route("/v1/rbac/who-can", get(rbac::who_can_route))
        .route("/v1/hygiene", get(hygiene::hygiene))
        .route("/v1/argo/diff", get(eco::argo_diff))
        .route("/v1/argo/refresh", post(eco::argo_refresh))
        .route("/v1/certs/renew", post(eco::cert_renew))
        .route("/v1/seal", post(seal::seal))
        .route("/v1/seal/controller", get(seal::controller))
        .route("/v1/policy-reports", get(eco::policy_reports))
        .route("/v1/images", get(scan::images_of))
        .route("/v1/scans", get(scan::list).post(scan::start))
        .route("/v1/scans/{id}", axum::routing::delete(scan::cancel))
        .route("/v1/pulse", get(pulse::pulse))
        .route("/v1/contexts", post(contexts::change))
        .route("/v1/custom", get(custom::list))
        .route("/v1/actions/custom", post(custom::run))
        .merge(logs::routes(Arc::default()))
        .layer(middleware::from_fn_with_state(state.clone(), auth))
        .with_state(state)
}

async fn auth(State(state): State<AppState>, req: Request, next: Next) -> Response {
    let ok = req
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .is_some_and(|t| state.token.matches(t));
    if ok {
        next.run(req).await
    } else {
        (
            StatusCode::UNAUTHORIZED,
            Json(json!({"error": "missing or invalid token"})),
        )
            .into_response()
    }
}

async fn health() -> Json<serde_json::Value> {
    Json(json!({"ok": true, "version": env!("CARGO_PKG_VERSION")}))
}

#[derive(Serialize)]
struct ClusterInfo {
    context: String,
    current: bool,
    policy: Policy,
    status: ClusterStatus,
}

async fn clusters(State(state): State<AppState>) -> Json<Vec<ClusterInfo>> {
    let current = state.kube.current();
    let kube = &state.kube;
    let infos = kube.contexts().into_iter().map(|ctx| {
        let config = state.config();
        let current = &current;
        async move {
            ClusterInfo {
                current: current.as_deref() == Some(ctx.as_str()),
                policy: resolve(&ctx, config.clusters.get(&ctx)),
                status: kube.status(&ctx).await,
                context: ctx,
            }
        }
    });
    Json(futures::future::join_all(infos).await)
}

#[derive(Deserialize)]
struct ResourcesQuery {
    ctx: String,
    refresh: Option<String>,
}

async fn resources(
    State(state): State<AppState>,
    Query(q): Query<ResourcesQuery>,
) -> Result<Json<Vec<ResourceInfo>>, (StatusCode, Json<serde_json::Value>)> {
    let refresh = matches!(q.refresh.as_deref(), Some("1" | "true"));
    match state.kube.resources(&q.ctx, refresh).await {
        Ok(l) => Ok(Json(l.as_ref().clone())),
        Err(e) => Err((
            StatusCode::BAD_GATEWAY,
            Json(json!({
                "message": classify(e.as_ref()).message(),
                "raw": format!("{e:#}"),
            })),
        )),
    }
}

#[derive(Deserialize)]
pub(crate) struct TableQuery {
    ctx: String,
    res: String,
    #[serde(default)]
    ns: String,
    #[serde(default)]
    labels: String,
    since: Option<u64>,
    #[serde(default)]
    wait: u64,
}

pub(crate) type Plain = (StatusCode, Json<serde_json::Value>);

pub(crate) fn bad_request(message: String) -> Plain {
    (
        StatusCode::BAD_REQUEST,
        Json(json!({"message": message, "raw": message})),
    )
}

/// The live table of `res`, opened when it isn't yet, and whether its objects have replicas to change.
async fn session(
    state: &AppState,
    q: &TableQuery,
    res: &str,
) -> Result<(Arc<tables::Session>, bool), Response> {
    let key = tables::Key {
        ctx: q.ctx.clone(),
        res: res.into(),
        ns: q.ns.clone(),
        labels: q.labels.clone(),
    };
    let session = match state.tables.get(&key) {
        Some(s) => s,
        None => {
            let unreachable = |e: anyhow::Error| {
                let body = TableResponse {
                    rev: 0,
                    total: 0,
                    hidden: 0,
                    scalable: false,
                    unread: None,
                    columns: Vec::new(),
                    rows: Vec::new(),
                    complete: false,
                    metrics: None,
                    error: Some(TableError {
                        kind: ErrorKind::Unreachable,
                        message: classify(e.as_ref()).message().into(),
                        raw: format!("{e:#}"),
                    }),
                };
                (StatusCode::BAD_GATEWAY, Json(body)).into_response()
            };
            let list = state
                .kube
                .resources(&q.ctx, false)
                .await
                .map_err(unreachable)?;
            let Some(res) = list.iter().find(|r| r.id == res) else {
                return Err(bad_request(format!("Unknown resource: {res}")).into_response());
            };
            let client = state.kube.client(&q.ctx).await.map_err(unreachable)?;
            state.tables.open(
                key,
                Source::new(client, res.clone(), &q.ns, &q.labels)
                    .with_columns(&state.config().columns),
            )
        }
    };
    let known = state.kube.resources(&q.ctx, false).await;
    let scalable = known.is_ok_and(|l| l.iter().any(|r| r.id == res && r.scalable));
    Ok((session, scalable))
}

/// Not a resource of Kubernetes: every kind that runs pods, in one table.
pub const WORKLOADS: &str = "kommand/workloads";

async fn workloads(
    state: &AppState,
    q: &TableQuery,
    view: &rows::Params,
    wait: Duration,
) -> Result<TableResponse, Response> {
    const KINDS: [(&str, &str); 5] = [
        ("Deployment", "apps/v1/deployments"),
        ("StatefulSet", "apps/v1/statefulsets"),
        ("DaemonSet", "apps/v1/daemonsets"),
        ("CronJob", "batch/v1/cronjobs"),
        ("Job", "batch/v1/jobs"),
    ];
    let mut all = Vec::new();
    for (_, res) in KINDS {
        all.push(session(state, q, res).await?.0);
    }
    tables::Shared::changed(&all, q.since, wait).await;
    let rev = tables::Shared::rev_of(&all);
    let (mut rows, mut complete, mut error) = (Vec::new(), true, None);
    for ((kind, _), s) in KINDS.iter().zip(&all) {
        let (columns, more, whole, wrong) = s.shared.now();
        rows.extend(more.into_iter().map(|r| rows::workload(kind, &columns, r)));
        complete &= whole;
        if let Some(e) = wrong {
            let message = match error.take() {
                Some(TableError { message, .. }) => format!("{message} · {kind}: {}", e.message),
                None => format!("Not read: {kind}: {}", e.message),
            };
            error = Some(TableError { message, ..e });
        }
    }
    let columns = rows::workload_columns();
    let (query, bad) = match view.query(&columns) {
        Ok(q) => (q, None),
        Err(b) => {
            let plain = rows::Params {
                filter: None,
                ..view.clone()
            };
            (plain.query(&columns).expect("no filter, no error"), Some(b))
        }
    };
    let mut page = rows::view(&rows, &query);
    if let Some(age) = query.age {
        rows::refresh_age(&mut page.rows, age, crate::triage::now_s());
    }
    // a kind one may not read doesn't hide the others, and is said
    let (error, unread) = if page.rows.is_empty() {
        (error, None)
    } else {
        (None, error)
    };
    Ok(TableResponse {
        rev,
        total: page.total,
        hidden: page.hidden,
        scalable: false,
        columns,
        unread,
        error: bad
            .map(|b| TableError {
                kind: ErrorKind::BadFilter,
                message: b.message,
                raw: b.raw,
            })
            .or(error),
        rows: page.rows,
        complete,
        metrics: None,
    })
}

/// Live table page. Caller mistakes (unknown ctx/res) are 400; a failing
/// cluster before any session exists is 502 with the table shape; failures of
/// a live session (forbidden...) are 200 with `error` set.
pub(crate) async fn table(
    State(state): State<AppState>,
    Query(q): Query<TableQuery>,
    Query(view): Query<rows::Params>,
) -> Result<Json<TableResponse>, Response> {
    if !state.kube.contexts().contains(&q.ctx) {
        return Err(bad_request(format!("Unknown context: {}", q.ctx)).into_response());
    }
    let wait = Duration::from_secs(q.wait);
    if q.res == WORKLOADS {
        let mut page = workloads(&state, &q, &view, wait).await?;
        custom::arrange(&mut page, &state.config().tables, &q.res, &q.ns);
        return Ok(Json(page));
    }
    let (session, scalable) = session(&state, &q, &q.res).await?;
    // from the triage session when one is open: a table doesn't start one
    let kind = match q.res.as_str() {
        "v1/pods" => Some(metrics::PODS),
        "v1/nodes" => Some(metrics::NODES),
        _ => None,
    };
    let triage = kind.and_then(|_| state.triage.peek(&q.ctx));
    let measured = triage.as_ref().map(|s| &s.inner.metrics).zip(kind);
    let mut page = session
        .shared
        .respond_with(q.since, wait, &view, measured)
        .await;
    page.scalable = scalable;
    custom::arrange(&mut page, &state.config().tables, &q.res, &q.ns);
    Ok(Json(page))
}

/// Plain-words error body for a failed cluster call: `message` for people,
/// `raw` one key away.
pub(crate) fn failure(status: StatusCode, e: &anyhow::Error) -> Response {
    (
        status,
        Json(json!({
            "message": classify(e.as_ref()).message(),
            "raw": format!("{e:#}"),
        })),
    )
        .into_response()
}

/// An unknown context is the caller's mistake.
#[allow(clippy::result_large_err)]
pub(crate) fn known_ctx(state: &AppState, ctx: &str) -> Result<(), Response> {
    if state.kube.contexts().iter().any(|c| c == ctx) {
        return Ok(());
    }
    Err(bad_request(format!("Unknown context: {ctx}")).into_response())
}

/// Resolve `(ctx, res)` to a discovered resource: unknown ctx/res are the
/// caller's mistake (400), an unreachable cluster is 502.
pub(crate) async fn find_resource(
    state: &AppState,
    ctx: &str,
    res: &str,
) -> Result<ResourceInfo, Response> {
    if !state.kube.contexts().iter().any(|c| c == ctx) {
        return Err(bad_request(format!("Unknown context: {ctx}")).into_response());
    }
    let list = state
        .kube
        .resources(ctx, false)
        .await
        .map_err(|e| failure(StatusCode::BAD_GATEWAY, &e))?;
    list.iter()
        .find(|r| r.id == res)
        .cloned()
        .ok_or_else(|| bad_request(format!("Unknown resource: {res}")).into_response())
}

#[derive(Deserialize)]
pub(crate) struct IncidentsQuery {
    ctx: String,
    #[serde(default)]
    ns: String,
    since: Option<u64>,
    #[serde(default)]
    wait: u64,
}

#[derive(Deserialize)]
pub(crate) struct AppsQuery {
    ctx: String,
    #[serde(default)]
    ns: String,
    /// The application whose detail comes along.
    #[serde(default)]
    app: String,
    since: Option<u64>,
    #[serde(default)]
    wait: u64,
}

/// Applications of a context, long-polled on `since`, with one's detail.
pub(crate) async fn applications(
    State(state): State<AppState>,
    Query(q): Query<AppsQuery>,
) -> Result<Json<AppsResponse>, Response> {
    if !state.kube.contexts().contains(&q.ctx) {
        return Err(bad_request(format!("Unknown context: {}", q.ctx)).into_response());
    }
    let session = state
        .triage
        .open(&state.kube, &q.ctx)
        .await
        .map_err(|e| failure(StatusCode::BAD_GATEWAY, &e))?;
    let wait = Duration::from_secs(q.wait);
    Ok(Json(
        session
            .inner
            .respond_apps(&q.ns, &q.app, q.since, wait)
            .await,
    ))
}

/// Incidents of a context (`ns` keeps cluster-wide ones), long-polled on `since`.
/// A cluster that can't be reached still answers 200: its sources say why.
pub(crate) async fn incidents(
    State(state): State<AppState>,
    Query(q): Query<IncidentsQuery>,
) -> Result<Json<IncidentsResponse>, Response> {
    if !state.kube.contexts().contains(&q.ctx) {
        return Err(bad_request(format!("Unknown context: {}", q.ctx)).into_response());
    }
    let session = state
        .triage
        .open(&state.kube, &q.ctx)
        .await
        .map_err(|e| failure(StatusCode::BAD_GATEWAY, &e))?;
    let wait = Duration::from_secs(q.wait);
    Ok(Json(session.inner.respond(&q.ns, q.since, wait).await))
}
