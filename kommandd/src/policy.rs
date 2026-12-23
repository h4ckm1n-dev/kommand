//! Server-side safety policy (spec §7). Pure: no I/O.

use axum::{
    http::StatusCode,
    response::{IntoResponse, Response},
    Json,
};
use serde::{Deserialize, Serialize};
use serde_json::json;

pub use crate::config::{ClusterSettings, Confirm, Mode};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Policy {
    pub mode: Mode,
    pub confirm: Confirm,
    pub prod: bool,
}

/// How an action is tagged. `Terminal` covers exec, attach, port-forward and
/// debug shells; reading logs is a `Read`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ActionKind {
    Read,
    Write,
    Danger,
    Terminal,
}

/// What the caller supplied to confirm a non-read action.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub struct ConfirmGiven {
    #[serde(default)]
    pub confirmed: bool,
    #[serde(default)]
    pub typed: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refusal {
    ReadOnly,
    NeedsConfirm {
        level: Confirm,
        expect: Option<String>,
    },
    /// A non-read action with no object name can never be confirmed.
    MissingObject,
}

/// Effective policy: explicit settings win; otherwise `prod` is true when the
/// context name contains "prod" (case-insensitive). Prod is always strict, even
/// with `confirm = "normal"` set: what `/v1/clusters` reports is what `check`
/// enforces.
pub fn resolve(ctx: &str, s: Option<&ClusterSettings>) -> Policy {
    let prod = s
        .and_then(|s| s.prod)
        .unwrap_or_else(|| ctx.to_lowercase().contains("prod"));
    let confirm = if prod {
        Confirm::Strict
    } else {
        s.and_then(|s| s.confirm).unwrap_or(Confirm::Normal)
    };
    let mode = s.and_then(|s| s.mode).unwrap_or(Mode::Normal);
    Policy {
        mode,
        confirm,
        prod,
    }
}

pub fn check(
    p: &Policy,
    kind: ActionKind,
    object_name: &str,
    c: &ConfirmGiven,
) -> Result<(), Refusal> {
    if kind == ActionKind::Read {
        return Ok(());
    }
    if p.mode == Mode::ReadOnly {
        return Err(Refusal::ReadOnly);
    }
    if object_name.is_empty() {
        return Err(Refusal::MissingObject);
    }
    // `prod` is enforced here too, so a hand-built Policy cannot weaken it.
    let strict = p.confirm == Confirm::Strict || p.prod;
    if strict {
        if c.typed.as_deref() == Some(object_name) {
            return Ok(());
        }
        return Err(Refusal::NeedsConfirm {
            level: Confirm::Strict,
            expect: Some(object_name.to_string()),
        });
    }
    // Non-prod, normal confirm: shells/forwards open freely; changes need a click.
    if kind == ActionKind::Terminal || c.confirmed {
        return Ok(());
    }
    Err(Refusal::NeedsConfirm {
        level: Confirm::Normal,
        expect: None,
    })
}

impl Refusal {
    pub fn message(&self) -> String {
        match self {
            Refusal::ReadOnly => "Read-only: this cluster refuses any change.".into(),
            Refusal::MissingObject => "Object not named: action refused.".into(),
            Refusal::NeedsConfirm {
                level: Confirm::Normal,
                ..
            } => "Confirmation required.".into(),
            Refusal::NeedsConfirm {
                level: Confirm::Strict,
                expect,
            } => format!(
                "Strict confirmation required: type the name \"{}\".",
                expect.as_deref().unwrap_or("")
            ),
        }
    }
}

impl IntoResponse for Refusal {
    fn into_response(self) -> Response {
        let message = self.message();
        match self {
            Refusal::MissingObject => (
                StatusCode::BAD_REQUEST,
                Json(json!({"error": "missing_object", "message": message})),
            ),
            Refusal::ReadOnly => (
                StatusCode::FORBIDDEN,
                Json(json!({"error": "read_only", "message": message})),
            ),
            Refusal::NeedsConfirm { level, expect } => (
                StatusCode::PRECONDITION_FAILED,
                Json(json!({
                    "error": "confirmation_required",
                    "level": level,
                    "expect": expect,
                    "message": message,
                })),
            ),
        }
        .into_response()
    }
}
