//! `POST /v1/contexts`: renames a cluster of the kubeconfig, or takes it out. `kubectl config` writes the file, as it knows
//! which of several holds the context. What protects the cluster follows its new name: written there before the name changes.

use std::time::Duration;

use axum::{
    extract::State,
    http::StatusCode,
    response::{IntoResponse, Response},
    Json,
};
use serde::Deserialize;
use serde_json::{json, Value};
use toml_edit::{DocumentMut, Item};

use crate::{
    config,
    objects::{kubectl, plain},
    policy::{resolve, Confirm, ConfirmGiven, Policy, Refusal},
    server::{bad_request, failure, known_ctx, AppState},
    settings::{edit, read, write},
};

#[derive(Deserialize)]
pub struct Change {
    ctx: String,
    /// Its new name; none: it is taken out.
    rename: Option<String>,
    #[serde(default)]
    confirm: ConfirmGiven,
}

/// kommandd.toml where `to` has what `from` has, and is protected as it is, whatever its name says.
fn follow(text: &str, from: &str, to: &str, now: &Policy) -> anyhow::Result<String> {
    let mut doc: DocumentMut = text.parse()?;
    let of = doc.get("clusters").and_then(|c| c.get(from)).cloned();
    if let (Some(t), Some(all)) = (
        of,
        doc.get_mut("clusters").and_then(Item::as_table_like_mut),
    ) {
        all.insert(to, t);
    }
    // its settings are copied; protected by its name alone, it stays so. A new name that says "prod" protects by itself
    let out = doc.to_string();
    match now.prod {
        true => edit(&out, Some(to), "prod", &json!(true)),
        false => Ok(out),
    }
}

pub async fn change(
    State(state): State<AppState>,
    Json(b): Json<Change>,
) -> Result<Json<Value>, Response> {
    known_ctx(&state, &b.ctx)?;
    let refuse = |m: String| bad_request(m).into_response();
    let broken = |e: anyhow::Error| failure(StatusCode::INTERNAL_SERVER_ERROR, &e);
    let to = b.rename.as_deref().map(str::trim);
    if let Some(n) = to {
        if n.is_empty() || n.len() > 253 || n.chars().any(char::is_control) {
            return Err(refuse("Type the cluster's new name".into()));
        }
        if state.kube.contexts().iter().any(|c| c == n) {
            return Err(refuse(format!("There is already a cluster named {n}")));
        }
    }
    let strict = to.is_none();
    let typed = b.confirm.typed.as_deref() == Some(&b.ctx);
    if !(typed || !strict && b.confirm.confirmed) {
        return Err(Refusal::NeedsConfirm {
            level: if strict {
                Confirm::Strict
            } else {
                Confirm::Normal
            },
            expect: strict.then(|| b.ctx.clone()),
        }
        .into_response());
    }
    if let (Some(n), Some(path)) = (to, state.config.path.as_deref()) {
        let _one = state.config.writing.lock().unwrap();
        let now = state.config();
        let policy = resolve(&b.ctx, now.clusters.get(&b.ctx));
        let text = read(path).map_err(broken)?;
        let text = follow(&text, &b.ctx, n, &policy).map_err(broken)?;
        let file = config::parse(&text).map_err(broken)?;
        write(path, &text).map_err(broken)?;
        let mut new = (*now).clone();
        new.clusters
            .extend(file.clusters.get(n).map(|s| (n.to_string(), s.clone())));
        state.config.set(new);
    }
    let mut args = vec!["config"];
    match to {
        Some(n) => args.extend(["rename-context", "--", &b.ctx, n]),
        None => args.extend(["delete-context", "--", &b.ctx]),
    }
    let args: Vec<String> = args.into_iter().map(String::from).collect();
    let out = kubectl(&args, None, Duration::from_secs(10), "kubectl config").await?;
    if !out.status.success() {
        let raw = String::from_utf8_lossy(&out.stderr);
        return Err(plain(
            StatusCode::BAD_GATEWAY,
            "kubectl could not change the kubeconfig",
            raw.trim(),
        ));
    }
    state.kube.reload(&b.ctx).map_err(broken)?;
    state.triage.forget(&b.ctx);
    state.tables.forget(&b.ctx);
    // kubectl only warns when it takes out the context in use
    let warning = String::from_utf8_lossy(&out.stderr).trim().to_string();
    tracing::info!(ctx = b.ctx, to, "context changed");
    let warning = (!warning.is_empty()).then_some(warning);
    Ok(Json(json!({"warning": warning, "message": match to {
        Some(n) => format!("{} is now named {n}. What the Timeline recorded stays under the old name.", b.ctx),
        None => format!("{} is out of the kubeconfig; the cluster itself is untouched.", b.ctx),
    }})))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_cluster_stays_as_protected_under_its_new_name() {
        let text = "# mine\n[clusters.eu-prod]\nprometheus = \"m/p:9090\"\n";
        let was = resolve(
            "eu-prod",
            config::parse(text).unwrap().clusters.get("eu-prod"),
        );
        let new = follow(text, "eu-prod", "europe", &was).unwrap();
        let c = config::parse(&new).unwrap();
        assert_eq!(resolve("europe", c.clusters.get("europe")), was);
        assert!(was.prod && new.starts_with("# mine"));
        assert_eq!(c.clusters["europe"].prometheus.as_deref(), Some("m/p:9090"));
        let none = follow("", "prod", "x", &resolve("prod", None)).unwrap();
        assert!(config::parse(&none).unwrap().clusters["x"].prod == Some(true));
        let becomes = follow("", "x", "x-prod", &resolve("x", None)).unwrap();
        let c = config::parse(&becomes).unwrap();
        assert!(
            resolve("x-prod", c.clusters.get("x-prod")).prod,
            "its new name protects it"
        );
    }
}
