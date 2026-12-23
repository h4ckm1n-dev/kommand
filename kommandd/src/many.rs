//! One action on several objects of a kind, each checked and answered on its own; and objects created, or
//! deleted, from YAML files of this Mac.
// Handlers return `Response` as the error: the size is irrelevant on this path.
#![allow(clippy::result_large_err)]

use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use std::time::Duration;

use axum::{
    extract::State,
    http::StatusCode,
    response::{IntoResponse, Response},
    Json,
};
use futures::StreamExt;
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::{
    actions::{self, DeleteBody},
    admin::refuse,
    nodes,
    objects::{api_for, plain, tool, tool_with, valid_input, valid_label, API_TIMEOUT},
    ops::{self, visible, MANAGER},
    policy::{check, resolve, ActionKind, ConfirmGiven},
    server::{failure, find_resource, known_ctx, AppState},
};

/// Objects changed by one request.
const MOST: usize = 200;
/// Asked at the same time.
const AT_ONCE: usize = 8;

#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Act {
    Delete,
    Restart,
    Scale,
    Cordon,
    Uncordon,
}

#[derive(Clone, Deserialize)]
pub struct Item {
    #[serde(default)]
    ns: String,
    name: String,
    #[serde(default)]
    uid: Option<String>,
}

#[derive(Deserialize)]
pub struct ManyBody {
    ctx: String,
    res: String,
    action: Act,
    items: Vec<Item>,
    #[serde(default)]
    replicas: Option<i32>,
    #[serde(default)]
    propagation: Option<String>,
    #[serde(default)]
    force: bool,
    #[serde(default)]
    confirm: ConfirmGiven,
}

fn by_argo(n: usize) -> String {
    format!("Argo CD manages {n} of them: it may put back what git says.")
}

/// What a strict cluster wants typed: the name of one object, the number of several.
pub fn expected<'a>(mut names: impl ExactSizeIterator<Item = &'a str>) -> String {
    match names.len() {
        1 => names.next().unwrap_or_default().into(),
        n => format!("{n} objects"),
    }
}

/// Refused when the object is no longer the one marked, recreated since under the same name.
async fn same(state: &AppState, ctx: &str, res: &str, i: &Item) -> Result<(), Response> {
    let Some(uid) = &i.uid else { return Ok(()) };
    valid_input(&i.ns, &i.name)?;
    let res = find_resource(state, ctx, res).await?;
    let down = |e: anyhow::Error| failure(StatusCode::BAD_GATEWAY, &e);
    let api = api_for(state.kube.client(ctx).await.map_err(down)?, &res, &i.ns)?;
    let live = tokio::time::timeout(API_TIMEOUT, api.get_metadata_opt(&i.name))
        .await
        .map_err(|_| ops::timeout_failure())?
        .map_err(|e| down(e.into()))?;
    if live.is_some_and(|o| o.metadata.uid.as_ref() != Some(uid)) {
        let m = "It was recreated since it was marked: mark it again";
        return Err(plain(StatusCode::CONFLICT, m, m));
    }
    Ok(())
}

async fn said(r: Result<Json<Value>, Response>) -> (bool, u16, String, Value) {
    match r {
        Ok(Json(v)) => {
            let message = v["message"].as_str().unwrap_or("Done").into();
            (true, 200, message, v["warning"].clone())
        }
        Err(r) => {
            let code = r.status().as_u16();
            let b = axum::body::to_bytes(r.into_body(), 1 << 20).await;
            let v: Value = serde_json::from_slice(&b.unwrap_or_default()).unwrap_or_default();
            (
                false,
                code,
                v["message"].as_str().unwrap_or("Refused").into(),
                Value::Null,
            )
        }
    }
}

pub async fn many(
    State(state): State<AppState>,
    Json(b): Json<ManyBody>,
) -> Result<Json<Value>, Response> {
    if b.items.is_empty() || b.items.len() > MOST {
        return Err(refuse(format!("From 1 to {MOST} objects at a time")));
    }
    let kind = match b.action {
        Act::Delete => ActionKind::Danger,
        _ => ActionKind::Write,
    };
    let policy = resolve(&b.ctx, state.config().clusters.get(&b.ctx));
    let expect = expected(b.items.iter().map(|i| i.name.as_str()));
    check(&policy, kind, &expect, &b.confirm).map_err(IntoResponse::into_response)?;
    let one = |i: &Item| {
        // the number was typed for all: each object's own door is opened with its own name
        let confirm = json!({"confirmed": true, "typed": i.name});
        let mut body =
            json!({"ctx": b.ctx, "res": b.res, "ns": i.ns, "name": i.name, "confirm": confirm});
        match b.action {
            Act::Delete => {
                body["uid"] = json!(i.uid);
                body["propagation"] = json!(b.propagation);
                body["force"] = json!(b.force);
            }
            Act::Scale => body["replicas"] = json!(b.replicas),
            _ => {}
        }
        let (state, act, item) = (state.clone(), b.action, i.clone());
        let (ctx, res) = (b.ctx.clone(), b.res.clone());
        let (ns, name) = (i.ns.clone(), i.name.clone());
        async move {
            fn read<T: serde::de::DeserializeOwned>(v: Value) -> Result<Json<T>, Response> {
                serde_json::from_value(v)
                    .map(Json)
                    .map_err(|e| refuse(format!("Not understood: {e}")))
            }
            let r = async {
                if act != Act::Delete {
                    same(&state, &ctx, &res, &item).await?; // a delete sends the uid itself
                }
                let state = State(state);
                match act {
                    Act::Delete => actions::delete(state, read::<DeleteBody>(body)?).await,
                    Act::Restart => ops::restart(state, read(body)?).await,
                    Act::Scale => ops::scale(state, read(body)?).await,
                    Act::Cordon => nodes::cordon(state, read(body)?).await,
                    Act::Uncordon => nodes::uncordon(state, read(body)?).await,
                }
            };
            let (ok, code, message, warning) = said(r.await).await;
            // what one wanted gone is gone
            let ok = ok || (act == Act::Delete && code == 404);
            json!({"ns": ns, "name": name, "ok": ok, "message": message, "warning": warning})
        }
    };
    let jobs: Vec<_> = b.items.iter().map(one).collect();
    let results: Vec<Value> = futures::stream::iter(jobs)
        .buffered(AT_ONCE)
        .collect()
        .await;
    let bad = results.iter().filter(|r| r["ok"] == false).count();
    let done = results.len() - bad;
    let message = match bad {
        0 => format!("Done on {done} objects of {}", b.ctx),
        _ => format!("Done on {done}, refused on {bad} of {}", b.ctx),
    };
    let managed = results.iter().filter(|r| r["warning"].is_string()).count();
    let warning = (managed > 0).then(|| by_argo(managed));
    Ok(Json(
        json!({"message": message, "results": results, "failed": bad, "warning": warning}),
    ))
}

// ---- from files --------------------------------------------------------------------------------

/// All the YAML read at once.
const MAX_YAML: u64 = 4 << 20;
const KUBECTL: Duration = Duration::from_secs(60);

#[derive(Deserialize)]
pub struct FilesBody {
    ctx: String,
    /// For the objects that name none.
    #[serde(default)]
    ns: String,
    /// Typed in the app…
    #[serde(default)]
    yaml: String,
    /// …or a file, a folder or a kustomization of this Mac.
    #[serde(default)]
    path: String,
    #[serde(default)]
    delete: bool,
    /// Only what it would do.
    #[serde(default)]
    dry_run: bool,
    /// Of what was shown: the files may have changed since.
    #[serde(default)]
    digest: String,
    #[serde(default)]
    confirm: ConfirmGiven,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Named {
    pub kind: String,
    pub ns: Option<String>,
    pub name: String,
}

/// The objects a text holds, a `List` opened; an error in plain words.
pub fn objects_in(text: &str) -> Result<Vec<Named>, String> {
    let mut out = Vec::new();
    for (i, doc) in serde_yaml::Deserializer::from_str(text).enumerate() {
        let v = Value::deserialize(doc).map_err(|e| format!("Invalid YAML: {e}"))?;
        if v.is_null() {
            continue; // a `---` too many, or only comments
        }
        let items = match v["items"].as_array() {
            Some(l) if v["kind"].as_str().is_some_and(|k| k.ends_with("List")) => l.clone(),
            _ => vec![v],
        };
        for o in items {
            let of = |v: &Value| v.as_str().filter(|s| !s.is_empty()).map(str::to_string);
            let (Some(kind), Some(_)) = (of(&o["kind"]), of(&o["apiVersion"])) else {
                return Err(format!("Document {}: no kind or apiVersion", i + 1));
            };
            let name = of(&o["metadata"]["name"])
                .ok_or(format!("Document {} ({kind}): no metadata.name", i + 1))?;
            let ns = of(&o["metadata"]["namespace"]);
            out.push(Named { kind, ns, name });
        }
    }
    match out.is_empty() {
        true => Err("No object in it".into()),
        false => Ok(out),
    }
}

/// `~/x` and `/x`; nothing else: the daemon has no current folder worth naming.
fn local(path: &str) -> Result<PathBuf, String> {
    let path = path.trim();
    match path.strip_prefix("~/") {
        Some(rest) => std::env::var_os("HOME")
            .map(|h| Path::new(&h).join(rest))
            .ok_or("No home folder".into()),
        None if path.starts_with('/') => Ok(path.into()),
        None => Err("The path starts with / or ~/".into()),
    }
}

/// The YAML of a file, or of a folder's own files in the order of their names. `None`: a kustomization.
pub fn read_path(path: &Path) -> Result<Option<String>, String> {
    let no = |e: std::io::Error| format!("{}: {e}", path.display());
    let meta = std::fs::metadata(path).map_err(no)?;
    let is_yaml = |p: &Path| {
        let ext = p.extension().and_then(|e| e.to_str());
        ext.is_some_and(|e| ["yaml", "yml", "json"].contains(&e))
    };
    let files = if meta.is_dir() {
        let kust = ["kustomization.yaml", "kustomization.yml", "Kustomization"];
        if kust.iter().any(|k| path.join(k).is_file()) {
            return Ok(None);
        }
        let all = std::fs::read_dir(path).map_err(no)?;
        let mut l: Vec<PathBuf> = all.flatten().map(|e| e.path()).collect();
        l.retain(|p| p.is_file() && is_yaml(p));
        l.sort();
        l
    } else {
        vec![path.to_path_buf()]
    };
    if files.is_empty() {
        return Err(format!("{}: no YAML file in it", path.display()));
    }
    let (mut text, mut size) = (String::new(), 0);
    for f in files {
        size += std::fs::metadata(&f).map_err(no)?.len();
        if size > MAX_YAML {
            return Err("More than 4 MB of YAML: apply it in parts".into());
        }
        let one = std::fs::read_to_string(&f).map_err(|e| format!("{}: {e}", f.display()))?;
        text.push_str("---\n");
        text.push_str(one.trim_start_matches('\u{feff}'));
        text.push('\n');
    }
    Ok(Some(text))
}

fn digest(text: &str) -> String {
    let d = ring::digest::digest(&ring::digest::SHA256, text.as_bytes());
    d.as_ref().iter().map(|b| format!("{b:02x}")).collect()
}

/// kubectl masks a Secret's `data`, not the copies of the whole object that annotations keep in JSON.
/// ponytail: by their brace; a value quoted alone in an annotation, or a copy folded on several lines, still shows; compare with the live values if one does
fn no_copies(diff: &str) -> String {
    let mut secret = false;
    diff.lines()
        .map(|l| {
            if let Some(head) = l.strip_prefix("=== ") {
                secret = head.starts_with("v1.Secret.");
            }
            match l.find('{') {
                Some(_) if secret => format!(
                    "{}    (masked: a copy of the object)\n",
                    &l[..l.len().min(1)]
                ),
                _ => format!("{l}\n"),
            }
        })
        .collect()
}

/// `kubectl diff`'s output with a plain head per object, as the other diffs have.
pub fn plain_diff(text: &str) -> String {
    static HEAD: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^diff .*/(?:LIVE|MERGED)-\d+/(\S+)$").unwrap());
    let mut out = String::new();
    let mut head = false; // its --- and +++ lines name temporary files
    for l in text.lines() {
        if let Some(c) = HEAD.captures(l) {
            out.push_str(&format!("=== {}\n", &c[1]));
            head = true;
        } else if head && (l.starts_with("--- ") || l.starts_with("+++ ")) {
            head = l.starts_with("--- ");
        } else {
            out.push_str(l);
            out.push('\n');
        }
    }
    out
}

/// A file that goes with the request.
struct Gone(PathBuf);

impl Drop for Gone {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

pub async fn files(
    State(state): State<AppState>,
    Json(b): Json<FilesBody>,
) -> Result<Json<Value>, Response> {
    known_ctx(&state, &b.ctx)?;
    if !b.ns.is_empty() {
        valid_label("Namespace", &b.ns)?;
    }
    let err = |o: &std::process::Output| String::from_utf8_lossy(&o.stderr).trim().to_string();
    let text = if b.path.trim().is_empty() {
        b.yaml.clone()
    } else {
        let path = local(&b.path).map_err(refuse)?;
        match read_path(&path).map_err(refuse)? {
            Some(t) => t,
            None => {
                let args = ["kustomize".into(), path.to_string_lossy().into_owned()];
                let o = tool("kubectl", &args, None, KUBECTL, "kubectl kustomize").await?;
                if !o.status.success() {
                    let m = "This kustomization could not be built";
                    return Err(plain(StatusCode::BAD_REQUEST, m, &err(&o)));
                }
                String::from_utf8_lossy(&o.stdout).into_owned()
            }
        }
    };
    let all = objects_in(&text).map_err(refuse)?;
    let digest = digest(&text);
    let ns = if b.ns.is_empty() { "default" } else { &b.ns };
    // not `-n`: kubectl then refuses the objects of any other namespace
    let (file, paths) = crate::shell::overlaid(&state, &b.ctx, ns)?;
    let _gone = Gone(file);
    let on_cluster = |args: &[&str], text: String, what: &'static str| {
        let at = ["--context", b.ctx.as_str()];
        let args: Vec<String> = at.iter().chain(args).map(|a| a.to_string()).collect();
        let env = Some(("KUBECONFIG", paths.as_str()));
        async move { tool_with("kubectl", &args, Some(&text), KUBECTL, what, env).await }
    };
    if b.dry_run {
        let mut said = json!({"objects": all, "digest": digest, "expect": expected(all.iter().map(|o| o.name.as_str())), "ns": ns});
        if !b.delete {
            // against the server, which validates and says what would change; kubectl masks a Secret's data, no_copies the rest
            let args = ["diff", "--field-manager", MANAGER, "-f", "-"];
            let o = on_cluster(&args, text, "kubectl diff").await?;
            match o.status.code() {
                Some(0 | 1)
                    if o.stderr.is_empty() || !o.stdout.is_empty() || o.status.success() =>
                {
                    let diff = no_copies(&plain_diff(&String::from_utf8_lossy(&o.stdout)));
                    said["diff"] = json!(visible(&diff, true));
                }
                _ => {
                    // an object in a namespace made by the same files can't be compared yet
                    said["warning"] = json!(
                        "The cluster could not check all of it before: read the reason below."
                    );
                    said["raw"] = json!(visible(&err(&o), false));
                }
            }
        }
        return Ok(Json(said));
    }
    let policy = resolve(&b.ctx, state.config().clusters.get(&b.ctx));
    let kind = if b.delete {
        ActionKind::Danger
    } else {
        ActionKind::Write
    };
    let expect = expected(all.iter().map(|o| o.name.as_str()));
    check(&policy, kind, &expect, &b.confirm).map_err(IntoResponse::into_response)?;
    if b.digest != digest {
        let m = "The files have changed since they were shown: check them again";
        return Err(plain(StatusCode::CONFLICT, m, m));
    }
    let what: &[&str] = match b.delete {
        true => &["delete", "--ignore-not-found", "--wait=false", "-f", "-"],
        false => &["apply", "--field-manager", MANAGER, "-f", "-"],
    };
    let o = on_cluster(what, text, "kubectl").await?;
    let lines = visible(String::from_utf8_lossy(&o.stdout).trim(), false);
    tracing::info!(
        ctx = b.ctx,
        objects = all.len(),
        delete = b.delete,
        ok = o.status.success(),
        "files"
    );
    if !o.status.success() {
        let done = lines.lines().count();
        let m = match done {
            0 => "Refused by the cluster: nothing was changed".to_string(),
            n => format!("Stopped on a refusal: {n} of {} done", all.len()),
        };
        return Err(plain(
            StatusCode::BAD_GATEWAY,
            &m,
            format!("{lines}\n{}", visible(&err(&o), false)).trim(),
        ));
    }
    let message = match lines.is_empty() {
        true => format!("Nothing to do on {}", b.ctx),
        false => format!("{lines}\non {}", b.ctx),
    };
    Ok(Json(json!({ "message": message })))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_objects_of_a_text_are_named_or_it_is_refused() {
        let two = "---\n# only a comment\n---\napiVersion: v1\nkind: ConfigMap\nmetadata: {name: a, namespace: shop}\n---\napiVersion: v1\nkind: List\nitems:\n- {apiVersion: v1, kind: Secret, metadata: {name: b}}\n";
        let l = objects_in(two).unwrap();
        let say: Vec<_> = l
            .iter()
            .map(|o| (o.kind.as_str(), o.ns.as_deref(), o.name.as_str()))
            .collect();
        assert_eq!(
            say,
            [("ConfigMap", Some("shop"), "a"), ("Secret", None, "b")]
        );
        assert_eq!(objects_in("---\n").unwrap_err(), "No object in it");
        assert!(objects_in("a: 1").unwrap_err().contains("no kind"));
        assert!(
            objects_in("apiVersion: v1\nkind: Pod\nmetadata: {generateName: x-}")
                .unwrap_err()
                .contains("no metadata.name")
        );
        assert!(objects_in("a: [").unwrap_err().starts_with("Invalid YAML"));
    }

    #[test]
    fn a_folder_gives_its_own_files_in_order_and_a_kustomization_is_built() {
        let d = std::env::temp_dir().join(format!("kommand-files-{}", std::process::id()));
        std::fs::create_dir_all(d.join("sub")).unwrap();
        assert!(read_path(&d).unwrap_err().contains("no YAML file"));
        for (f, t) in [
            ("b.yml", "b: 1"),
            ("a.yaml", "a: 1"),
            ("notes.txt", "x"),
            ("sub/c.yaml", "c: 1"),
        ] {
            std::fs::write(d.join(f), t).unwrap();
        }
        assert_eq!(read_path(&d).unwrap().unwrap(), "---\na: 1\n---\nb: 1\n");
        std::fs::write(d.join("kustomization.yaml"), "resources: [a.yaml]").unwrap();
        assert_eq!(read_path(&d).unwrap(), None);
        std::fs::remove_dir_all(&d).unwrap();
        assert!(local("x/y").is_err());
    }

    #[test]
    fn one_is_named_several_are_counted() {
        assert_eq!(expected(["web"].into_iter()), "web");
        assert_eq!(expected(["a", "b"].into_iter()), "2 objects");
    }

    #[test]
    fn a_secret_s_copy_in_an_annotation_is_not_shown() {
        let copy = r#"       {"kind":"Secret","stringData":{"p":"s3cret"}}"#;
        let d = format!("=== v1.Secret.shop.db\n@@ -1 +1 @@\n{copy}\n-    app: a\n+    app: b\n=== v1.ConfigMap.shop.c\n+  x: '{{1}}'\n");
        let out = no_copies(&d);
        assert!(!out.contains("s3cret"), "{out}");
        assert!(
            out.contains("+    app: b") && out.contains("x: '{1}'"),
            "{out}"
        );
    }

    #[test]
    fn a_diff_names_objects_not_temporary_files() {
        let d = "diff -u -N /tmp/LIVE-1/v1.ConfigMap.shop.a /tmp/MERGED-2/v1.ConfigMap.shop.a\n--- /tmp/LIVE-1/v1.ConfigMap.shop.a\t2026\n+++ /tmp/MERGED-2/v1.ConfigMap.shop.a\t2026\n@@ -1 +1 @@\n--- a\n+b\n";
        assert_eq!(
            plain_diff(d),
            "=== v1.ConfigMap.shop.a\n@@ -1 +1 @@\n--- a\n+b\n"
        );
    }
}
