//! `GET /v1/settings` and `POST /v1/settings`: kommandd.toml as the settings page reads and changes it, one key
//! at a time, its comments kept. A change holds at once: nothing restarts, logs and port forwards go on.
//! What makes a cluster less protected wants its name typed; what deletes recorded history wants a yes.

use std::io::Write;
use std::path::Path;

use anyhow::{anyhow, bail, Context, Result};
use axum::{
    extract::State,
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::get,
    Json, Router,
};
use serde::Deserialize;
use serde_json::{json, Value};
use toml_edit::{DocumentMut, Item, Table};

use crate::{
    config::{self, Config, Confirm, HistorySettings, Mode, Record},
    policy::{resolve, Policy},
    server::AppState,
};

pub fn routes() -> Router<AppState> {
    Router::new().route("/v1/settings", get(show).post(change))
}

const OF_CLUSTER: [&str; 5] = ["mode", "confirm", "prod", "prometheus", "theme"];
const OF_HISTORY: [&str; 4] = ["record", "days", "max_mb", "git"];

#[derive(Deserialize)]
pub struct Change {
    /// The cluster it is about; none: the history.
    ctx: Option<String>,
    key: String,
    /// Null: back to the default.
    value: Value,
    #[serde(default)]
    typed: Option<String>,
    #[serde(default)]
    confirmed: bool,
}

/// `text` with `key` changed in `[clusters.<ctx>]`, or in `[history]`; everything else stays as written.
pub fn edit(text: &str, ctx: Option<&str>, key: &str, value: &Value) -> Result<String> {
    let known = if ctx.is_some() {
        &OF_CLUSTER[..]
    } else {
        &OF_HISTORY[..]
    };
    if !known.contains(&key) {
        bail!("unknown setting: {key:?}");
    }
    let mut doc: DocumentMut = text.parse().context("kommandd.toml can't be read")?;
    let mut at: &mut dyn toml_edit::TableLike = doc.as_table_mut();
    let path: Vec<&str> = ctx.map_or(vec!["history"], |c| vec!["clusters", c]);
    for (i, name) in path.iter().enumerate() {
        if at.get(name).is_none_or(Item::is_none) {
            if value.is_null() {
                return Ok(text.into());
            }
            let mut t = Table::new();
            t.set_implicit(i + 1 < path.len()); // no empty [clusters] line
            at.insert(name, Item::Table(t));
        }
        at = at
            .get_mut(name)
            .and_then(Item::as_table_like_mut)
            .ok_or_else(|| anyhow!("`{name}` is not a table in kommandd.toml"))?;
    }
    let mut new: toml_edit::Value = match value {
        Value::Null => {
            at.remove(key);
            return Ok(doc.to_string());
        }
        Value::Bool(b) => (*b).into(),
        Value::String(s) => s.as_str().into(),
        Value::Number(n) => n.as_i64().context("a whole number is expected")?.into(),
        _ => bail!("{key}: a text, a number or a yes/no is expected"),
    };
    match at.get_mut(key).and_then(Item::as_value_mut) {
        Some(old) => {
            *new.decor_mut() = old.decor().clone(); // the comment at the end of its line
            *old = new;
        }
        None => {
            at.insert(key, Item::Value(new));
        }
    }
    Ok(doc.to_string())
}

/// Whether `b` lets through what `a` stops or asks about.
fn weaker(a: &Policy, b: &Policy) -> bool {
    (a.prod && !b.prod)
        || (a.mode == Mode::ReadOnly && b.mode != Mode::ReadOnly)
        || (a.confirm == Confirm::Strict && b.confirm != Confirm::Strict)
}

/// What a change of the history deletes, if anything.
fn loses(a: &HistorySettings, b: &HistorySettings) -> Option<String> {
    if b.days < a.days {
        Some(format!(
            "Changes older than {} days will be deleted within the hour.",
            b.days
        ))
    } else if b.max_mb < a.max_mb {
        Some(format!(
            "Over {} MB, the oldest changes will be deleted within the hour.",
            b.max_mb
        ))
    } else if b.record == Record::Off && a.record != Record::Off {
        Some("Nothing will be recorded from now on: the Timeline will have a hole.".into())
    } else {
        None
    }
}

pub(crate) fn read(path: &Path) -> Result<String> {
    match std::fs::read_to_string(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
        r => r.with_context(|| format!("reading {}", path.display())),
    }
}

/// Whole or not at all, with the file's own rights, through a link if it is one.
pub(crate) fn write(path: &Path, text: &str) -> Result<()> {
    let path = path.canonicalize().unwrap_or_else(|_| path.into());
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let new = path.with_extension("toml.new");
    let mut f = std::fs::File::create(&new)?;
    f.write_all(text.as_bytes())?;
    f.sync_all()?; // an empty file after a power cut would be the default protections
    if let Ok(m) = path.metadata() {
        std::fs::set_permissions(&new, m.permissions())?;
    }
    std::fs::rename(&new, &path).with_context(|| format!("writing {}", path.display()))
}

/// `now` with the one key just written in `file`: what else was edited there by hand waits for a restart.
fn with(now: &Config, file: &Config, ctx: Option<&str>, key: &str) -> Config {
    let mut new = now.clone();
    let Some(c) = ctx else {
        let (to, from) = (&mut new.history, &file.history);
        match key {
            "record" => to.record = from.record,
            "days" => to.days = from.days,
            "max_mb" => to.max_mb = from.max_mb,
            _ => to.git = from.git,
        }
        return new;
    };
    let from = file.clusters.get(c).cloned().unwrap_or_default();
    let to = new.clusters.entry(c.into()).or_default();
    match key {
        "mode" => to.mode = from.mode,
        "confirm" => to.confirm = from.confirm,
        "prod" => to.prod = from.prod,
        "theme" => to.theme = from.theme,
        _ => to.prometheus = from.prometheus,
    }
    if *to == Default::default() && !file.clusters.contains_key(c) {
        new.clusters.remove(c);
    }
    new
}

/// What only counts at the start stays as it was.
fn kept(mut new: Config, now: &Config) -> Config {
    new.listen = now.listen;
    new.home = now.home.clone();
    new
}

fn view(state: &AppState) -> Value {
    let now = state.config();
    let current = state.kube.current();
    let clusters: Vec<Value> = state
        .kube
        .contexts()
        .into_iter()
        .map(|c| {
            let set = now.clusters.get(&c);
            json!({
                "context": c, "current": current.as_deref() == Some(&c),
                "policy": resolve(&c, set), "by_name": resolve(&c, None).prod,
                "set": set.cloned().unwrap_or_default(),
            })
        })
        .collect();
    let path = state.config.path.as_deref();
    let file = path.map(|p| read(p).and_then(|t| config::parse(&t)));
    json!({
        "path": path, "clusters": clusters,
        "history": now.history, "history_default": HistorySettings::default(),
        // edited by hand since: said, not applied behind anyone's back
        "edited": matches!(&file, Some(Ok(f)) if kept(f.clone(), &now) != *now),
        "broken": match &file { Some(Err(e)) => Some(format!("{e:#}")), _ => None },
    })
}

async fn show(State(state): State<AppState>) -> Json<Value> {
    Json(view(&state))
}

fn bad(e: impl std::fmt::Display) -> Response {
    let m = format!("{e:#}");
    (
        StatusCode::BAD_REQUEST,
        Json(json!({"error": "bad_request", "message": m})),
    )
        .into_response()
}

fn ask(message: String, expect: Option<&str>) -> Response {
    (
        StatusCode::CONFLICT,
        Json(json!({"error": "needs_confirm", "message": message, "expect": expect})),
    )
        .into_response()
}

/// Checks, writes and applies. True: the sessions must start anew.
#[allow(clippy::result_large_err)]
fn apply(state: &AppState, b: &Change) -> Result<bool, Response> {
    let live = &state.config;
    let _one = live.writing.lock().unwrap();
    let path = live
        .path
        .as_deref()
        .ok_or_else(|| bad("kommandd runs without a configuration file"))?;
    let ctx = b.ctx.as_deref();
    if ctx.is_some_and(|c| !state.kube.contexts().iter().any(|x| x == c)) {
        return Err(bad("This cluster is not in the kubeconfig"));
    }
    let text = read(path).map_err(bad)?;
    let on_disk = config::parse(&text).map_err(bad)?;
    let changed = edit(&text, ctx, &b.key, &b.value).map_err(bad)?;
    let now = live.get();
    let file = config::parse(&changed).map_err(bad)?;
    let new = with(&now, &file, ctx, &b.key);
    if let Some(c) = ctx {
        let less = |a: &Config, b: &Config| {
            weaker(
                &resolve(c, a.clusters.get(c)),
                &resolve(c, b.clusters.get(c)),
            )
        };
        // now, or once kommandd restarts on the file
        if (less(&now, &new) || less(&on_disk, &file)) && b.typed.as_deref() != Some(c) {
            return Err(ask(format!("{c} will be less protected."), Some(c)));
        }
    }
    let loss = loses(&now.history, &new.history).or_else(|| loses(&on_disk.history, &file.history));
    if let (Some(m), false) = (loss, b.confirmed) {
        return Err(ask(m, None));
    }
    write(path, &changed).map_err(bad)?;
    let history = new.history.clone();
    live.set(new);
    tracing::info!(ctx, key = b.key, "setting changed");
    match (state.triage.history(), history) {
        // against what it has: a change that failed here before is tried again
        (Ok(h), new) if h.settings() != new => h.set(new).map_err(bad),
        _ => Ok(false),
    }
}

async fn change(
    State(state): State<AppState>,
    Json(b): Json<Change>,
) -> Result<Json<Value>, Response> {
    let anew = apply(&state, &b)?;
    if anew || b.key == "record" {
        let s = state.clone();
        tokio::spawn(async move {
            if anew {
                s.triage.restart(&s.kube).await
            } else {
                s.triage.resume(&s.kube).await // "always" follows more clusters than those open
            }
        });
    }
    Ok(Json(view(&state)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_edit_keeps_the_rest_of_the_file() {
        let t = "# mine\n[clusters.a]\nprod = true # paying customers\n\n[[columns]]\nx = 1\n";
        let e = |t: &str, c, k, v| edit(t, c, k, &v).unwrap();
        let r = e(t, Some("a"), "prod", json!(false));
        assert_eq!(r, t.replace("prod = true", "prod = false"));
        let r = e(&r, Some("b.c/d"), "mode", json!("read-only"));
        assert!(
            r.starts_with("# mine\n") && r.contains("# paying customers"),
            "{r}"
        );
        assert!(
            r.contains("[clusters.\"b.c/d\"]\nmode = \"read-only\""),
            "{r}"
        );
        assert!(!r.contains("[clusters]\n"), "{r}");
        assert!(!e(&r, Some("b.c/d"), "mode", Value::Null).contains("read-only"));
        assert_eq!(e("", None, "days", json!(7)), "[history]\ndays = 7\n");
        assert_eq!(e("# x\n", None, "days", Value::Null), "# x\n");
        let inline = e(
            "clusters = { a = { prod = true } }\n",
            Some("a"),
            "prod",
            json!(false),
        );
        assert!(!config::parse(&inline).unwrap().clusters["a"].prod.unwrap());
        assert!(edit("", None, "listen", &json!("0.0.0.0:1")).is_err());
        assert!(edit("", Some("a"), "sealed_secrets", &json!("x/y")).is_err());
    }

    #[test]
    fn less_protection_is_told_apart() {
        let p = |t: &str| resolve("a", config::parse(t).unwrap().clusters.get("a"));
        let (none, prod) = (p(""), p("[clusters.a]\nprod = true"));
        let ro = p("[clusters.a]\nmode = \"read-only\"");
        let strict = p("[clusters.a]\nconfirm = \"strict\"");
        for s in [&prod, &ro, &strict] {
            assert!(weaker(s, &none) && !weaker(&none, s) && !weaker(s, s));
        }
        assert!(weaker(&prod, &strict) && !weaker(&strict, &prod));
    }
}
