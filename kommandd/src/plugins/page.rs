//! A plugin's page: its cards and tables, then the detail of one row.

use std::cmp::Ordering;
use std::collections::BTreeMap;

use axum::{
    extract::{Query, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    Json,
};
use k8s_openapi::jiff::Timestamp;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use super::{act, kind, read, read::Row, Card, Column, Plugin, Section, Table};
use crate::discovery::ResourceInfo;
use crate::metrics::quantity;
use crate::objects::{api_failure, api_for, valid_label, valid_target, API_TIMEOUT};
use crate::server::{bad_request, failure, find_resource, known_ctx, AppState};
use crate::triage::{now_s, rules::Ref};

/// Rows sent for one table, and lines for one section.
const MAX_ROWS: usize = 1000;
const MAX_LINES: usize = 300;
/// Lines kept of each group, sent with the page.
const MAX_MEMBERS: usize = 50;

#[derive(Debug, Clone, Default, Serialize, PartialEq)]
pub struct Cell {
    pub text: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tone: Option<String>,
    /// A date, in Unix seconds: the UI says it as an age.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub at: Option<i64>,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct Line {
    pub cells: Vec<Cell>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub object: Option<Ref>,
    /// For a grouped table: what is in it.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub sections: Vec<Shown>,
}

/// Lines under a title.
#[derive(Debug, Clone, Serialize)]
pub struct Shown {
    pub title: String,
    /// False: the columns are the lines, with one value each.
    pub list: bool,
    pub columns: Vec<String>,
    pub lines: Vec<Line>,
    pub total: usize,
}

fn tone_rank(t: Option<&str>) -> u8 {
    match t {
        Some("bad") => 0,
        Some("warn") => 1,
        None => 2,
        Some("ok") => 3,
        _ => 4,
    }
}

fn tone_of(tones: &BTreeMap<String, String>, value: &str) -> Option<String> {
    tones
        .get(value)
        .or_else(|| tones.get("*").filter(|_| !value.is_empty()))
        .cloned()
}

fn size(n: f64) -> String {
    let mi = n / 1_048_576.0;
    if mi >= 1024.0 {
        format!("{:.1} Gi", mi / 1024.0)
    } else {
        format!("{mi:.0} Mi")
    }
}

fn date(s: &str) -> Option<i64> {
    s.parse::<Timestamp>().ok().map(|t| t.as_second())
}

/// `rows`: one, or those of a group.
fn cell(c: &Column, rows: &[&Row]) -> Cell {
    let Some(first) = rows.first() else {
        return Cell::default();
    };
    if c.sum || !c.count.is_empty() {
        let n = if c.sum {
            rows.iter().map(|r| r.number(&c.path)).sum::<f64>()
        } else {
            rows.iter()
                .map(|r| r.text(&c.path))
                .filter(|v| c.count.iter().any(|x| x == "*" || x == v))
                .count() as f64
        };
        let tone = c.tone.clone().filter(|_| n > 0.0);
        return Cell {
            text: format!("{n}"),
            tone,
            at: None,
        };
    }
    if c.form.as_deref() == Some("age") {
        let at = rows.iter().filter_map(|r| date(&r.text(&c.path))).max();
        return Cell {
            at,
            ..Default::default()
        };
    }
    let mut text = first.text(&c.path);
    // `yes` says a thing is on: a field that says false is as good as absent
    let empty = matches!(text.as_str(), "" | "[]") || (c.yes.is_some() && text == "false");
    let tone = if c.tones.is_empty() {
        c.tone
            .clone()
            .filter(|_| text.parse::<f64>().map_or(!empty, |n| n > 0.0))
    } else {
        tone_of(&c.tones, &text)
    };
    match (&c.yes, &c.no) {
        (Some(yes), _) if !empty => text = yes.clone(),
        (_, Some(no)) if empty => text = no.clone(),
        _ => {}
    }
    match c.form.as_deref() {
        Some("short") => text = text.chars().take(8).collect(),
        Some("bytes") => {
            if let Some(n) = quantity(&text) {
                text = size(n);
            }
        }
        Some("image") => text = text.rsplit('/').next().unwrap_or(&text).to_string(),
        _ => {}
    }
    Cell {
        text,
        tone,
        at: None,
    }
}

fn sort(lines: &mut [Line], columns: &[Column], by: &[String]) {
    let keys: Vec<(usize, char)> = by
        .iter()
        .filter_map(|s| {
            let how = s
                .chars()
                .next()
                .filter(|c| matches!(c, '-' | '!'))
                .unwrap_or(' ');
            let name = s.trim_start_matches(['-', '!']);
            Some((columns.iter().position(|c| c.name == name)?, how))
        })
        .collect();
    lines.sort_by(|a, b| {
        keys.iter()
            .map(|(i, how)| {
                let (a, b) = (&a.cells[*i], &b.cells[*i]);
                if *how == '!' {
                    return tone_rank(a.tone.as_deref()).cmp(&tone_rank(b.tone.as_deref()));
                }
                let num = |c: &Cell| c.at.map(|t| t as f64).or_else(|| c.text.parse().ok());
                let o = match (num(a), num(b)) {
                    (Some(a), Some(b)) => a.total_cmp(&b),
                    (Some(_), None) => Ordering::Greater,
                    (None, Some(_)) => Ordering::Less,
                    _ => a.text.to_lowercase().cmp(&b.text.to_lowercase()),
                };
                if *how == '-' {
                    o.reverse()
                } else {
                    o
                }
            })
            .find(|o| o.is_ne())
            .unwrap_or(Ordering::Equal)
    });
}

/// The object a row is, or is in.
fn object(r: &Row) -> Option<Ref> {
    let (o, res) = (r.object(), r.res.as_ref()?);
    let ns = o["metadata"]["namespace"].as_str();
    Some(Ref {
        kind: read::say(&o["kind"]),
        res: Some(res.to_string()),
        namespace: ns.map(Into::into),
        name: read::say(&o["metadata"]["name"]),
    })
}

fn section(s: &Section, rows: Vec<Row>, list: bool, max: usize, kinds: &[ResourceInfo]) -> Shown {
    let rows: Vec<Row> = rows
        .into_iter()
        .filter(|r| s.only.as_ref().is_none_or(|t| r.passes(t)))
        .collect();
    let total = rows.len();
    let line = |r: &Row| {
        let object = match &s.object {
            None => object(r).filter(|_| list),
            Some(o) => {
                let (k, api) = (r.text(&o.kind), r.text(&o.group));
                // a group, or an apiVersion
                let g = api
                    .split_once('/')
                    .map_or(if api == "v1" { "" } else { &api }, |x| x.0);
                let (ns, name) = (r.text(&o.namespace), r.text(&o.name));
                let res = kinds
                    .iter()
                    .find(|x| x.kind == k && x.group == g)
                    .map(|x| x.id.clone());
                (!name.is_empty()).then(|| Ref {
                    kind: k,
                    res,
                    namespace: Some(ns).filter(|n| !n.is_empty()),
                    name,
                })
            }
        };
        Line {
            cells: s.columns.iter().map(|c| cell(c, &[r])).collect(),
            object,
            sections: Vec::new(),
        }
    };
    let mut lines: Vec<Line> = rows.iter().map(line).collect();
    sort(&mut lines, &s.columns, &s.sort);
    lines.truncate(max);
    Shown {
        title: s.title.clone(),
        list,
        columns: s.columns.iter().map(|c| c.name.clone()).collect(),
        lines,
        total,
    }
}

fn table(t: &Table, rows: &[Row], kinds: &[ResourceInfo]) -> Value {
    let rows: Vec<&Row> = rows
        .iter()
        .filter(|r| t.only.as_ref().is_none_or(|x| r.passes(x)))
        .collect();
    let mut lines: Vec<Line> = match &t.group {
        None => rows
            .iter()
            .map(|r| Line {
                cells: t.columns.iter().map(|c| cell(c, &[r])).collect(),
                object: object(r),
                sections: Vec::new(),
            })
            .collect(),
        Some(g) => {
            let mut by: BTreeMap<String, Vec<&Row>> = BTreeMap::new();
            for r in rows {
                by.entry(r.text(g)).or_default().push(r);
            }
            by.values()
                .map(|l| Line {
                    cells: t.columns.iter().map(|c| cell(c, l)).collect(),
                    object: None,
                    sections: t
                        .sections
                        .iter()
                        .map(|s| {
                            section(
                                s,
                                l.iter().map(|r| (*r).clone()).collect(),
                                true,
                                MAX_MEMBERS,
                                kinds,
                            )
                        })
                        .collect(),
                })
                .collect()
        }
    };
    let total = lines.len();
    sort(&mut lines, &t.columns, &t.sort);
    lines.truncate(MAX_ROWS);
    json!({"title": t.title, "columns": t.columns.iter().map(|c| &c.name).collect::<Vec<_>>(), "lines": lines, "total": total, "empty": t.empty, "grouped": t.group.is_some()})
}

fn card(c: &Card, rows: &[Row], running: Option<&read::Running>, now: i64) -> Value {
    let mut parts: Vec<(String, f64, Option<String>)> = match &c.by {
        Some(by) => {
            let mut n: BTreeMap<String, f64> = BTreeMap::new();
            for r in rows {
                let v = r.text(by);
                *n.entry(if v.is_empty() { "Unknown".into() } else { v })
                    .or_default() += 1.0;
            }
            n.into_iter()
                .map(|(v, n)| (v.clone(), n, tone_of(&c.tones, &v)))
                .collect()
        }
        None => c
            .parts
            .iter()
            .map(|p| {
                let n = match (&p.sum, &p.when) {
                    (Some(s), _) => rows.iter().map(|r| r.number(s)).sum(),
                    (_, Some(t)) => rows.iter().filter(|r| r.passes(t)).count() as f64,
                    _ => 0.0,
                };
                (p.label.clone(), n, p.tone.clone())
            })
            .collect(),
    };
    if c.by.is_some() {
        parts.sort_by_key(|(_, n, t)| (tone_rank(t.as_deref()), std::cmp::Reverse(*n as i64)));
    }
    let latest = c
        .fresh
        .as_ref()
        .and_then(|f| rows.iter().filter_map(|r| date(&r.text(f))).max());
    let covers = c
        .covers
        .then(|| running.map(|x| x.covered(rows.iter().map(Row::object))))
        .flatten();
    json!({
        "title": c.title,
        "opens": c.opens,
        "rows": rows.len(),
        "parts": parts.into_iter().map(|(label, n, tone)| json!({"label": label, "n": n, "tone": tone})).collect::<Vec<_>>(),
        "latest": latest,
        "stale": latest.is_some_and(|t| now - t > i64::from(c.stale_days) * 86_400),
        "covers": covers,
        // asked for, and unknown: never passed over in silence
        "uncounted": c.covers && covers.is_none(),
    })
}

#[derive(Deserialize)]
pub struct PageQuery {
    ctx: String,
    id: String,
    #[serde(default)]
    ns: String,
    /// The cards alone, for Security's overview.
    #[serde(default)]
    cards: bool,
}

pub(super) fn find(state: &AppState, id: &str) -> Result<Plugin, Response> {
    let (l, _) = super::all(&state.config().home);
    let found = l.into_iter().find(|p| p.id == id);
    found.ok_or_else(|| bad_request(format!("Unknown plugin: {id}")).into_response())
}

pub async fn page(
    State(state): State<AppState>,
    Query(q): Query<PageQuery>,
) -> Result<Json<Value>, Response> {
    known_ctx(&state, &q.ctx)?;
    if !q.ns.is_empty() {
        valid_label("Namespace", &q.ns)?;
    }
    let p = find(&state, &q.id)?;
    let (rows, notes, running) = read::sources(&state, &q.ctx, &q.ns, &p).await?;
    let kinds = state
        .kube
        .resources(&q.ctx, false)
        .await
        .map_err(read::down)?;
    let now = now_s();
    let cards: Vec<Value> = p
        .cards
        .iter()
        .map(|c| card(c, &rows[&c.from], running.as_ref(), now))
        .collect();
    let tables: Vec<Value> = if q.cards {
        Vec::new()
    } else {
        p.tables
            .iter()
            .map(|t| table(t, &rows[&t.from], &kinds))
            .collect()
    };
    Ok(Json(
        json!({"id": p.id, "name": p.name, "about": p.about, "cards": cards, "tables": tables, "notes": notes}),
    ))
}

#[derive(Deserialize)]
pub struct DetailQuery {
    ctx: String,
    id: String,
    table: String,
    res: String,
    #[serde(default)]
    ns: String,
    name: String,
}

/// One object, whole.
pub(super) async fn live(
    state: &AppState,
    ctx: &str,
    res: &ResourceInfo,
    ns: &str,
    name: &str,
) -> Result<Value, Response> {
    valid_target(res, ns, name)?;
    let client = state.kube.client(ctx).await.map_err(read::down)?;
    let api = api_for(client, res, ns)?;
    let o = tokio::time::timeout(API_TIMEOUT, api.get(name))
        .await
        .map_err(|_| {
            failure(
                StatusCode::GATEWAY_TIMEOUT,
                &anyhow::anyhow!("timed out after 15 s"),
            )
        })?
        .map_err(|e| api_failure(e, "read", res, ns))?;
    let mut v = serde_json::to_value(o).unwrap_or_default();
    if let Some(m) = v["metadata"].as_object_mut() {
        m.remove("managedFields");
    }
    v["kind"] = json!(res.kind);
    Ok(v)
}

/// What a row holds, and what can be done to it now.
pub async fn detail(
    State(state): State<AppState>,
    Query(q): Query<DetailQuery>,
) -> Result<Json<Value>, Response> {
    let p = find(&state, &q.id)?;
    let Some(t) = p.tables.iter().find(|t| t.title == q.table) else {
        return Err(bad_request(format!("Unknown table: {}", q.table)).into_response());
    };
    let res = find_resource(&state, &q.ctx, &q.res).await?;
    // only what the plugin itself lists
    if !p.sources[&t.from].kinds.contains(&act::plural(&res)) {
        return Err(
            bad_request(format!("{} is not one of this table's kinds", res.kind)).into_response(),
        );
    }
    let kinds = state
        .kube
        .resources(&q.ctx, false)
        .await
        .map_err(read::down)?;
    let row = Row {
        at: live(&state, &q.ctx, &res, &q.ns, &q.name).await?,
        parent: None,
        res: Some(res.id.as_str().into()),
    };
    let sections: Vec<Shown> = t
        .sections
        .iter()
        .map(|s| match &s.each {
            Some(each) => section(
                s,
                read::elements(row.clone(), each),
                true,
                MAX_LINES,
                &kinds,
            ),
            None => section(s, vec![row.clone()], false, 1, &kinds),
        })
        .filter(|s| s.total > 0)
        .collect();
    Ok(Json(
        json!({"sections": sections, "actions": act::offered(&p, &res, &row)}),
    ))
}

/// Whether the cluster still has the kind a plugin's action is for.
pub(super) fn is_for(on: &[String], res: &ResourceInfo, kinds: &[ResourceInfo]) -> bool {
    on.iter()
        .any(|k| kind(kinds, k).is_some_and(|r| r.id == res.id))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plugins::{parse, Part, Test};

    fn row(v: Value) -> Row {
        Row {
            at: v,
            parent: None,
            res: Some("acme.dev/v1/things".into()),
        }
    }

    #[test]
    fn a_field_that_says_false_is_off() {
        let c = Column {
            name: "STATE".into(),
            path: ".spec.paused".into(),
            yes: Some("paused".into()),
            no: Some("on".into()),
            ..Default::default()
        };
        let say = |spec: Value| {
            let at = json!({ "spec": spec });
            cell(
                &c,
                &[&Row {
                    at,
                    parent: None,
                    res: None,
                }],
            )
            .text
        };
        assert_eq!(say(json!({"paused": true})), "paused");
        assert_eq!(say(json!({"paused": false})), "on");
        assert_eq!(say(json!({})), "on");
    }

    #[test]
    fn a_card_counts_sums_and_says_how_old_it_is() {
        let now = date("2025-12-20T00:00:00Z").unwrap();
        let rows = [
            row(json!({"s": "Healthy", "n": 2, "t": "2025-12-01T00:00:00Z"})),
            row(json!({"s": "Degraded", "n": 3, "t": "2025-12-02T00:00:00Z"})),
            row(json!({"s": "Healthy"})),
        ];
        let c = Card {
            title: "x".into(),
            from: "x".into(),
            by: Some(".s".into()),
            tones: [
                ("Healthy".to_string(), "ok".to_string()),
                ("Degraded".to_string(), "bad".to_string()),
            ]
            .into(),
            parts: vec![],
            fresh: Some(".t".into()),
            stale_days: 7,
            covers: true,
            opens: None,
        };
        let v = card(&c, &rows, None, now);
        assert_eq!(
            v["parts"],
            json!([{"label": "Degraded", "n": 1.0, "tone": "bad"}, {"label": "Healthy", "n": 2.0, "tone": "ok"}])
        );
        assert_eq!(
            (v["stale"].as_bool(), v["uncounted"].as_bool()),
            (Some(true), Some(true))
        );
        let part = |label: &str, sum: Option<&str>, when: Option<Test>| Part {
            label: label.into(),
            tone: None,
            sum: sum.map(Into::into),
            when,
        };
        let c = Card {
            by: None,
            parts: vec![
                part("n", Some(".n"), None),
                part(
                    "dated",
                    None,
                    Some(Test {
                        path: ".t".into(),
                        there: Some(true),
                        ..Default::default()
                    }),
                ),
            ],
            ..c
        };
        let v = card(&c, &rows, None, now);
        assert_eq!(
            (v["parts"][0]["n"].as_f64(), v["parts"][1]["n"].as_f64()),
            (Some(5.0), Some(2.0))
        );
    }

    #[test]
    fn a_grouped_table_counts_and_the_worst_comes_first() {
        let p = parse("demo", r#"
name = "Demo"
[detect]
kinds = ["reports.acme.dev"]
[sources.results]
kinds = ["reports.acme.dev"]
each = ".results[*]"
[[tables]]
title = "Policies"
from = "results"
group = ".policy"
sort = ["-FAIL", "POLICY"]
columns = [{ name = "POLICY", path = ".policy" }, { name = "FAIL", path = ".result", count = ["fail"], tone = "bad" }, { name = "PASS", path = ".result", count = ["pass"] }]
[[tables.sections]]
title = "Refused"
only = { path = ".result", is = ["fail"] }
columns = [{ name = "OBJECT", path = "^.scope.name" }]
"#).unwrap();
        let report = |n: &str, r: &str| {
            row(
                json!({"kind": "Report", "metadata": {"name": n}, "scope": {"name": n}, "results": [{"policy": "a", "result": "pass"}, {"policy": "b", "result": r}]}),
            )
        };
        let rows: Vec<Row> = [report("web", "fail"), report("db", "pass")]
            .into_iter()
            .flat_map(|r| read::elements(r, ".results[*]"))
            .collect();
        let v = table(&p.tables[0], &rows, &[]);
        let texts = |l: &Value| {
            l["cells"]
                .as_array()
                .unwrap()
                .iter()
                .map(|c| c["text"].as_str().unwrap().to_string())
                .collect::<Vec<_>>()
        };
        assert_eq!(texts(&v["lines"][0]), ["b", "1", "1"]);
        assert_eq!(v["lines"][0]["cells"][1]["tone"], "bad");
        assert_eq!(texts(&v["lines"][1]), ["a", "0", "2"]);
        assert!(v["lines"][1]["cells"][1].get("tone").is_none());
        let refused = &v["lines"][0]["sections"][0];
        assert_eq!(
            (
                refused["total"].as_u64(),
                refused["lines"][0]["cells"][0]["text"].as_str()
            ),
            (Some(1), Some("web"))
        );
    }

    #[test]
    fn states_sort_by_how_bad_they_are() {
        let tones: BTreeMap<String, String> = [("Bad", "bad"), ("Good", "ok"), ("*", "warn")]
            .map(|(a, b)| (a.to_string(), b.to_string()))
            .into();
        let col = Column {
            name: "S".into(),
            path: ".s".into(),
            tones,
            ..Default::default()
        };
        let mut l: Vec<Line> = ["Good", "Odd", "Bad"]
            .map(|s| Line {
                cells: vec![cell(&col, &[&row(json!({"s": s}))])],
                ..Default::default()
            })
            .into();
        sort(&mut l, &[col], &["!S".into()]);
        assert_eq!(
            l.iter()
                .map(|x| x.cells[0].text.as_str())
                .collect::<Vec<_>>(),
            ["Bad", "Odd", "Good"]
        );
    }
}
