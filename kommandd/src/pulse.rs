//! `GET /v1/pulse`: the whole cluster in a few figures, for Triage's header: nodes ready, what is used and what is asked
//! for against what the nodes can give, and the warnings of the last hour.

use std::time::Duration;

use axum::{
    extract::{Query, State},
    http::StatusCode,
    response::Response,
    Json,
};
use k8s_openapi::api::core::v1::Event;
use kube::api::{Api, ListParams};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::{
    metrics::{Bounds, SPARK},
    server::{failure, known_ctx, AppState},
    triage::now_s,
};

/// Slices of the last hour, five minutes each.
const SLICES: usize = 12;
/// Warnings read at most.
const MOST: u32 = 1000;

#[derive(Deserialize)]
pub struct PulseQuery {
    ctx: String,
}

/// How many warnings were last seen in each slice of the hour before `now`, oldest first.
pub fn slices(seen: impl Iterator<Item = i64>, now: i64) -> [usize; SLICES] {
    let mut out = [0; SLICES];
    for at in seen {
        let ago = (now - at).max(0) / 300;
        if let Some(n) = SLICES
            .checked_sub(1 + ago as usize)
            .and_then(|i| out.get_mut(i))
        {
            *n += 1;
        }
    }
    out
}

/// When an event was last seen: its fields depend on who wrote it.
fn seen(e: &Event) -> Option<i64> {
    let series = e
        .series
        .as_ref()
        .and_then(|s| s.last_observed_time.as_ref());
    let last = e.last_timestamp.as_ref().map(|t| t.0.as_second());
    series
        .or(e.event_time.as_ref())
        .map(|t| t.0.as_second())
        .max(last)
        .or(e
            .metadata
            .creation_timestamp
            .as_ref()
            .map(|t| t.0.as_second()))
}

pub async fn pulse(
    State(state): State<AppState>,
    Query(q): Query<PulseQuery>,
) -> Result<Json<Value>, Response> {
    known_ctx(&state, &q.ctx)?;
    let session = state.triage.open(&state.kube, &q.ctx).await;
    let session = session.map_err(|e| failure(StatusCode::BAD_GATEWAY, &e))?;
    let client = state.kube.client(&q.ctx).await;
    let client = client.map_err(|e| failure(StatusCode::BAD_GATEWAY, &e))?;
    let lp = ListParams::default().fields("type=Warning").limit(MOST);
    let api = Api::<Event>::all(client);
    let events = tokio::time::timeout(Duration::from_secs(10), api.list(&lp));
    let now = now_s();
    let warnings = match events.await {
        Ok(Ok(l)) => json!({"slices": slices(l.items.iter().filter_map(seen), now), "minutes": 5,
            "more": l.metadata.continue_.is_some_and(|c| !c.is_empty())}),
        Ok(Err(e)) => json!({"error": e.to_string()}),
        Err(_) => json!({"error": "timed out after 10 s"}),
    };
    Ok(Json(body(&session.inner, now, warnings)))
}

fn body(inner: &crate::triage::Inner, now: i64, warnings: Value) -> Value {
    let [ready, cordoned, total] = inner.nodes();
    let (asked, allocatable) = inner.capacity();
    let trend = inner.metrics.nodes_trend(now, SPARK);
    let of = |i: usize| {
        let give: &Bounds = &allocatable;
        json!({"allocatable": give[i], "requested": asked[i], "now": trend.last().map(|p| p[i]),
            "spark": trend.iter().map(|p| p[i]).collect::<Vec<_>>()})
    };
    json!({"nodes": {"ready": ready, "cordoned": cordoned, "total": total},
        "cpu": of(0), "mem": of(1), "metrics": inner.metrics.note(crate::metrics::NODES), "warnings": warnings})
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn warnings_go_in_the_slice_they_were_last_seen_in() {
        let now = 1_000_000;
        let s = slices(
            [now, now - 299, now - 300, now - 3599, now - 3600, now + 5].into_iter(),
            now,
        );
        assert_eq!((s[11], s[10], s[0]), (3, 1, 1));
        assert_eq!(s.iter().sum::<usize>(), 5, "older than an hour: left out");
    }
}
