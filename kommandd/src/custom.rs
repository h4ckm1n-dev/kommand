//! The user's own actions, columns, tables, aliases and jumps, from kommandd.toml. An action is a command: a list of
//! arguments where `{name}`, `{ns}`… stand for a whole argument, never for a part of one, so what the
//! cluster calls things can't become shell text. It opens in a terminal, like a shell, under the same
//! policy as every action: `danger` unless it says otherwise.
// Handlers return `Response` as the error: the size is irrelevant on this path.
#![allow(clippy::result_large_err)]

use std::{
    collections::{BTreeMap, HashSet},
    time::Duration,
};

use anyhow::{bail, Result};
use axum::{
    extract::State,
    http::StatusCode,
    response::{IntoResponse, Response},
    Json,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::{
    actions::hold,
    nodes::main_container,
    objects::{plain, tool, valid_input, valid_label, valid_target},
    policy::{check, resolve, ActionKind, ConfirmGiven},
    server::{bad_request, failure, find_resource, AppState},
    tables::{rows::Column as Shown, TableResponse},
};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Tag {
    Read,
    Write,
    #[default]
    Danger,
}

impl From<Tag> for ActionKind {
    fn from(t: Tag) -> ActionKind {
        match t {
            Tag::Read => ActionKind::Read,
            Tag::Write => ActionKind::Write,
            Tag::Danger => ActionKind::Danger,
        }
    }
}

/// `[[actions]]`
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Action {
    pub name: String,
    /// Kinds it is offered on (`Pod`, `Deployment`); none: every kind.
    #[serde(default)]
    pub kinds: Vec<String>,
    pub argv: Vec<String>,
    #[serde(default)]
    pub tag: Tag,
    /// Its own key, `alt-<letter>`.
    #[serde(default)]
    pub key: Option<String>,
    /// What to type before it runs: `ask = ["branch"]` fills `{branch}`.
    #[serde(default)]
    pub ask: Vec<String>,
    /// Without a terminal: its last lines are said once it ends.
    #[serde(default)]
    pub background: bool,
}

/// `[[columns]]`: a label, an annotation or any field, shown in a resource's table.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Column {
    /// The resource, as in the API: `v1/pods`, `apps/v1/deployments`.
    pub res: String,
    pub name: String,
    pub label: Option<String>,
    pub annotation: Option<String>,
    /// `.spec.nodeName`, `.spec.containers[*].image`, `.status.allocatable['nvidia.com/gpu']`
    pub path: Option<String>,
}

/// `[[tables]]`: the order of a table's columns, and those left out.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Layout {
    pub res: String,
    /// Only while this namespace is shown.
    pub ns: Option<String>,
    /// These first, in this order.
    #[serde(default)]
    pub order: Vec<String>,
    #[serde(default)]
    pub hide: Vec<String>,
}

/// `[[aliases]]`: a word in ⌘K, and a key, for a table with its namespace and filter.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Alias {
    pub name: String,
    pub res: String,
    /// None: the namespace shown; "": all of them.
    pub ns: Option<String>,
    #[serde(default)]
    pub filter: String,
    #[serde(default)]
    pub faults: bool,
    #[serde(default)]
    pub key: Option<String>,
}

/// `[[jumps]]`: the table ↵ opens from a kind, and its rows: those with `labels`, or the one of this `name`. Each is a
/// field of the object (`.spec.selector`), or for labels a text where `{name}` is the object's name.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Jump {
    pub from: String,
    pub to: String,
    pub labels: Option<String>,
    pub name: Option<String>,
    /// The field that says the namespace; none: the object's own.
    pub ns: Option<String>,
}

/// `[thresholds]`: from which share of its limit a figure turns yellow, then red.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields, default)]
pub struct Thresholds {
    pub cpu: [u8; 2],
    pub mem: [u8; 2],
}
impl Default for Thresholds {
    fn default() -> Self {
        Thresholds {
            cpu: [80, 90],
            mem: [80, 90],
        }
    }
}

// ---- a field of an object ----------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
pub enum Step {
    Key(String),
    Nth(usize),
    All,
    /// `[?(@.type=="Ready")]`: the elements whose field is this text.
    Where(String, String),
}

/// The part of JSONPath that kubectl's own columns use; `None` when it isn't understood.
pub fn steps(path: &str) -> Option<Vec<Step>> {
    let (mut rest, mut out) = (path, Vec::new());
    while !rest.is_empty() {
        if let Some(r) = rest.strip_prefix('.') {
            let end = r.find(['.', '[']).unwrap_or(r.len());
            let key = &r[..end];
            if key.is_empty() || key.contains([']', '\'', ' ', '{', '}']) {
                return None;
            }
            out.push(Step::Key(key.into()));
            rest = &r[end..];
        } else if let Some(r) = rest.strip_prefix("['") {
            let (key, r) = r.split_once("']")?;
            out.push(Step::Key(key.into()));
            rest = r;
        } else {
            let (n, r) = rest.strip_prefix('[')?.split_once(']')?;
            out.push(match n {
                "*" => Step::All,
                n if n.starts_with('?') => {
                    let (key, want) = n
                        .strip_prefix("?(@.")?
                        .strip_suffix(')')?
                        .split_once("==")?;
                    let quoted = |q| want.trim().strip_prefix(q)?.strip_suffix(q);
                    let want = quoted('"').or_else(|| quoted('\''))?;
                    Step::Where(key.trim().into(), want.into())
                }
                n => Step::Nth(n.parse().ok()?),
            });
            rest = r;
        }
    }
    (!out.is_empty()).then_some(out)
}

pub fn pick<'a>(v: &'a Value, path: &[Step]) -> Vec<&'a Value> {
    path.iter().fold(vec![v], |at, step| {
        at.into_iter()
            .flat_map(|v| match step {
                Step::Key(k) => v.get(k).into_iter().collect(),
                Step::Nth(i) => v.get(i).into_iter().collect(),
                Step::Where(k, want) => {
                    let l = v.as_array().into_iter().flatten();
                    l.filter(|x| x[k.as_str()] == want.as_str()).collect()
                }
                Step::All => match v {
                    Value::Array(l) => l.iter().collect(),
                    Value::Object(o) => o.values().collect(),
                    _ => Vec::new(),
                },
            })
            .collect()
    })
}

/// As a cell: several values one after the other.
pub fn cell(v: &Value, path: &[Step]) -> String {
    let say = |v: &Value| match v {
        Value::String(s) => s.clone(),
        Value::Null => String::new(),
        v => v.to_string(),
    };
    pick(v, path)
        .into_iter()
        .map(say)
        .collect::<Vec<_>>()
        .join(",")
}

/// The columns as the user wants them for this table, `ns` being the namespace shown. The layout of a namespace comes
/// before the one of everywhere.
pub fn arrange(page: &mut TableResponse, layouts: &[Layout], res: &str, ns: &str) {
    let of = |want: Option<&str>| {
        layouts
            .iter()
            .find(|l| l.res == res && l.ns.as_deref() == want)
    };
    let Some(l) = of(Some(ns)).or_else(|| of(None)) else {
        return;
    };
    let is = |c: &Shown, n: &String| c.name.eq_ignore_ascii_case(n);
    let place = |n| page.columns.iter().position(|c| is(c, n));
    let mut order: Vec<usize> = l.order.iter().filter_map(place).collect();
    let first = order.len();
    for (i, c) in page.columns.iter().enumerate() {
        if !order.contains(&i) && !l.hide.iter().any(|n| is(c, n)) {
            order.push(i);
        }
    }
    page.columns = order
        .iter()
        .enumerate()
        .map(|(at, &i)| {
            let mut c = page.columns[i].clone();
            if at < first {
                c.priority = 0; // asked for by name: always shown
            }
            c
        })
        .collect();
    for r in &mut page.rows {
        r.cells = order
            .iter()
            .map(|&i| r.cells.get(i).cloned().unwrap_or_default())
            .collect();
    }
}

const PLACEHOLDERS: [&str; 6] = ["{ctx}", "{ns}", "{name}", "{kind}", "{res}", "{container}"];

/// `{col:Status}`: what the row says in that column.
fn is_column(arg: &str) -> bool {
    arg.starts_with("{col:") && arg.ends_with('}')
}

/// Programs that act on a cluster, by default the kubeconfig's current one: not the one whose policy
/// was checked.
const CLUSTER_TOOLS: [&str; 24] = [
    "kubectl",
    "kubecolor",
    "oc",
    "k3s",
    "k0s",
    "microk8s",
    "minikube",
    "helm",
    "helmfile",
    "k9s",
    "stern",
    "kubetail",
    "kubectx",
    "kubens",
    "flux",
    "cmctl",
    "istioctl",
    "linkerd",
    "cilium",
    "velero",
    "kubeseal",
    "kapp",
    "skaffold",
    "popeye",
];

/// A cluster tool named anywhere in the command: run directly, by its path, through `env`, `watch` or
/// in a shell's script.
fn cluster_tool(argv: &[String]) -> Option<&str> {
    argv.iter()
        .flat_map(|a| a.split(|c: char| !(c.is_ascii_alphanumeric() || "-_./".contains(c))))
        .map(|w| w.rsplit('/').next().unwrap_or(w))
        .find(|w| CLUSTER_TOOLS.contains(w) || w.starts_with("kubectl-"))
}

impl Action {
    /// Whether the command is told which cluster to act on.
    fn names_cluster(&self) -> bool {
        self.argv.iter().any(|a| a == "{ctx}")
    }

    /// kubectl and helm run directly: `{ctx}` must be their context, not any argument.
    fn context_flag(&self) -> Option<&'static str> {
        match self.argv.first()?.rsplit('/').next()? {
            "kubectl" | "kubecolor" | "oc" => Some("--context"),
            "helm" => Some("--kube-context"),
            _ => None,
        }
    }
}

pub(crate) fn validate(raw: &crate::config::Raw) -> Result<()> {
    let (actions, columns) = (&raw.actions, &raw.columns);
    let mut keys = HashSet::new();
    let own = actions.iter().map(|a| (&a.name, &a.key));
    for (name, key) in own.chain(raw.aliases.iter().map(|a| (&a.name, &a.key))) {
        let Some(k) = key else { continue };
        let letter = k.strip_prefix("alt-").map(str::as_bytes);
        if !matches!(letter, Some([c]) if c.is_ascii_lowercase()) {
            bail!("\"{name}\": key is written \"alt-<letter>\" (the other keys are Kommand's own), got {k:?}");
        }
        if !keys.insert(k) {
            bail!("\"{name}\": {k} is already the key of another action or alias");
        }
    }
    for (i, a) in raw.aliases.iter().enumerate() {
        if a.name.trim().is_empty() || raw.aliases[..i].iter().any(|b| b.name == a.name) {
            bail!(
                "[[aliases]]: each alias has a name, used only once (got {:?})",
                a.name
            );
        }
    }
    for l in &raw.tables {
        if l.hide.iter().any(|h| h.eq_ignore_ascii_case("name")) {
            bail!("[[tables]] {}: the name can't be hidden", l.res);
        }
    }
    for j in &raw.jumps {
        let field = |p: &Option<String>| p.as_ref().is_none_or(|p| steps(p).is_some());
        let labels = j.labels.as_ref().filter(|l| l.starts_with('.'));
        if j.labels.is_some() == j.name.is_some() {
            bail!("[[jumps]] from {}: give labels or name", j.from);
        }
        if !field(&j.name) || !field(&j.ns) || !field(&labels.cloned()) {
            bail!(
                "[[jumps]] from {}: a field is written \".spec.secretName\"",
                j.from
            );
        }
    }
    for (what, [warn, bad]) in [("cpu", raw.thresholds.cpu), ("mem", raw.thresholds.mem)] {
        if !(1..=100).contains(&bad) || warn > bad || warn == 0 {
            bail!("[thresholds]: {what} is two percentages, yellow then red, as [80, 90]");
        }
    }
    for (i, a) in actions.iter().enumerate() {
        let n = &a.name;
        if n.trim().is_empty() || actions[..i].iter().any(|b| b.name == *n) {
            bail!("[[actions]]: each action has a name, used only once (got {n:?})");
        }
        match a.argv.first() {
            Some(p) if !p.is_empty() && !p.contains('{') => {}
            _ => bail!("action \"{n}\": argv starts with the program to run"),
        }
        if let Some(flag) = a.context_flag() {
            if !a.argv.windows(2).any(|w| w[0] == flag && w[1] == "{ctx}") {
                bail!("action \"{n}\": add \"{flag}\", \"{{ctx}}\", otherwise it acts on kubectl's current cluster, not on the one shown");
            }
        } else if let (Some(t), false) = (cluster_tool(&a.argv), a.names_cluster()) {
            bail!("action \"{n}\": {t} must be given {{ctx}}, otherwise it acts on kubectl's current cluster, not on the one shown");
        }
        for (i, n) in a.ask.iter().enumerate() {
            let fits = !n.is_empty()
                && n.bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"-_".contains(&c));
            let slot = format!("{{{n}}}");
            if !fits || PLACEHOLDERS.contains(&slot.as_str()) || a.ask[..i].contains(n) {
                bail!(
                    "action \"{}\": ask is a list of words of its own, got {n:?}",
                    a.name
                );
            }
            if !a.argv.contains(&slot) {
                bail!(
                    "action \"{}\": {slot} is asked for and not used in argv",
                    a.name
                );
            }
        }
        for arg in &a.argv {
            if arg.contains("{col:") && !is_column(arg) {
                bail!("action \"{n}\": {{col:…}} must be a whole argument, not a part of {arg:?}");
            }
            if let Some(p) = PLACEHOLDERS
                .iter()
                .find(|p| arg.contains(**p) && arg != **p)
            {
                bail!("action \"{n}\": {p} must be a whole argument, not a part of {arg:?}");
            }
        }
    }
    for c in columns {
        let given = [&c.label, &c.annotation, &c.path];
        if given.iter().filter(|x| x.is_some()).count() != 1 {
            bail!(
                "column \"{}\": give a label, an annotation or a path",
                c.name
            );
        }
        if c.path.as_ref().is_some_and(|p| steps(p).is_none()) {
            bail!(
                "column \"{}\": a path is written \".spec.nodeName\"",
                c.name
            );
        }
        if c.res == "v1/secrets" && c.label.is_none() {
            // tools copy a Secret's values there
            bail!(
                "column \"{}\": a Secret's values may be there: only its labels can be shown",
                c.name
            );
        }
    }
    Ok(())
}

/// The command for one object. A value that would read as an option is refused.
pub fn fill(argv: &[String], values: &BTreeMap<String, String>) -> Result<Vec<String>, String> {
    argv.iter()
        .map(|a| match values.get(a) {
            Some(v) if v.starts_with('-') => {
                Err(format!("{a} is {v:?}: it would be taken for an option"))
            }
            Some(v) if v.chars().any(char::is_control) => {
                Err(format!("{a} holds a character that can't be typed"))
            }
            Some(v) => Ok(v.clone()),
            None if is_column(a) => Err(format!("This table has no column {}", &a[5..a.len() - 1])),
            None => Ok(a.clone()),
        })
        .collect()
}

pub async fn list(State(state): State<AppState>) -> Json<Value> {
    let config = state.config();
    let l = config.actions.iter().map(|a| {
        json!({"name": a.name, "kinds": a.kinds, "argv": a.argv, "tag": a.tag, "cluster": a.names_cluster(),
            "key": a.key, "ask": a.ask, "background": a.background})
    });
    Json(json!({
        "actions": l.collect::<Vec<_>>(), "aliases": config.aliases, "thresholds": config.thresholds,
        "jumps": config.jumps.iter().map(|j| &j.from).collect::<Vec<_>>(),
        "themes": config.clusters.iter().filter_map(|(c, s)| Some((c, s.theme.as_ref()?))).collect::<BTreeMap<_, _>>(),
    }))
}

#[derive(Deserialize)]
pub struct RunBody {
    action: String,
    ctx: String,
    res: String,
    #[serde(default)]
    ns: String,
    name: String,
    /// The container chosen; none: a pod's main one.
    #[serde(default)]
    container: String,
    /// What was typed for each `ask`.
    #[serde(default)]
    values: BTreeMap<String, String>,
    /// The row as the table shows it, by column.
    #[serde(default)]
    cells: BTreeMap<String, String>,
    #[serde(default)]
    confirm: ConfirmGiven,
}

/// How long a background action may take.
const BACKGROUND: Duration = Duration::from_secs(300);

/// The command to open in a terminal, once policy allows it; one of the background runs here instead.
pub async fn run(
    State(state): State<AppState>,
    Json(b): Json<RunBody>,
) -> Result<Json<Value>, Response> {
    let refuse = |m: String| bad_request(m).into_response();
    let config = state.config();
    let Some(a) = config.actions.iter().find(|a| a.name == b.action) else {
        return Err(refuse(format!("Unknown action: {:?}", b.action)));
    };
    let policy = resolve(&b.ctx, state.config().clusters.get(&b.ctx));
    check(&policy, a.tag.into(), &b.name, &b.confirm).map_err(IntoResponse::into_response)?;
    valid_input(&b.ns, &b.name)?;
    let res = find_resource(&state, &b.ctx, &b.res).await?;
    valid_target(&res, &b.ns, &b.name)?;
    if !a.kinds.is_empty() && !a.kinds.contains(&res.kind) {
        return Err(refuse(format!(
            "\"{}\" does not apply to a {} object",
            a.name, res.kind
        )));
    }
    let mut container = b.container;
    if container.is_empty() && res.id == "v1/pods" && a.argv.iter().any(|x| x == "{container}") {
        let client = state.kube.client(&b.ctx).await;
        let client = client.map_err(|e| failure(StatusCode::BAD_GATEWAY, &e))?;
        let pods = kube::Api::<k8s_openapi::api::core::v1::Pod>::namespaced(client, &b.ns);
        let pod = crate::admin::timed(pods.get(&b.name)).await?;
        let pod = pod.map_err(|e| crate::admin::failed(e, "read", &res, &b.ns, &b.name))?;
        container = main_container(&pod).unwrap_or_default();
    }
    if !container.is_empty() {
        valid_label("Container", &container)?;
    } else if a.argv.iter().any(|x| x == "{container}") {
        return Err(refuse(format!("\"{}\" is for a pod's container", a.name)));
    }
    let fixed = [&b.ctx, &b.ns, &b.name, &res.kind, &res.id, &container];
    let own = PLACEHOLDERS.iter().zip(fixed);
    let mut values: BTreeMap<String, String> =
        own.map(|(k, v)| (k.to_string(), v.clone())).collect();
    values.extend(
        b.cells
            .into_iter()
            .map(|(k, v)| (format!("{{col:{k}}}"), v)),
    );
    for n in &a.ask {
        let Some(v) = b.values.get(n).filter(|v| !v.is_empty() && v.len() <= 1000) else {
            return Err(refuse(format!("\"{}\" asks for {n}", a.name)));
        };
        values.insert(format!("{{{n}}}"), v.clone());
    }
    let argv = fill(&a.argv, &values).map_err(refuse)?;
    if a.background {
        let out = tool(&argv[0], &argv[1..], None, BACKGROUND, &a.name).await?;
        let all = [&out.stdout[..], &out.stderr[..]].concat();
        let all = String::from_utf8_lossy(&all);
        let lines: Vec<&str> = all.trim().lines().collect();
        let end = lines[lines.len().saturating_sub(3)..].join("\n");
        let what = format!("{} · {} · {}", a.name, b.name, b.ctx);
        return match out.status.success() {
            true => Ok(Json(
                json!({"message": format!("Done: {what}\n{end}").trim()}),
            )),
            false => Err(plain(
                StatusCode::BAD_GATEWAY,
                format!("Failed: {what}\n{end}").trim(),
                &all,
            )),
        };
    }
    Ok(Json(json!({
        "argv": hold(argv, "end of the command"),
        "title": format!("{} · {} · {}", a.name, b.name, b.ctx),
    })))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::parse;

    #[test]
    fn an_action_is_danger_unless_it_says_otherwise() {
        let c = parse("[[actions]]\nname = \"a\"\nargv = [\"echo\", \"{name}\"]\n[[actions]]\nname = \"b\"\nargv = [\"echo\"]\ntag = \"read\"\nkinds = [\"Pod\"]\n").unwrap();
        assert_eq!(c.actions[0].tag, Tag::Danger);
        assert_eq!(c.actions[1].tag, Tag::Read);
        assert!(parse("[[actions]]\nname = \"a\"\nargv = [\"x\"]\ntag = \"terminal\"\n").is_err());
    }

    #[test]
    fn a_cluster_tool_is_told_which_cluster() {
        let c = |argv: &str| parse(&format!("[[actions]]\nname = \"a\"\nargv = {argv}\n"));
        for bad in [
            r#"["kubectl", "delete", "pod", "{name}"]"#,
            r#"["/opt/homebrew/bin/helm", "test", "{name}"]"#,
            r#"["kubectl", "get", "pod", "{ctx}"]"#,
            r#"["env", "A=b", "kubectl", "get", "pod"]"#,
            r#"["sh", "-c", "sleep 1;kubectl get pod"]"#,
            r#"["stern", "{name}"]"#,
            r#"["kubectl-neat", "{name}"]"#,
        ] {
            assert!(c(bad).is_err(), "{bad}");
        }
        for ok in [
            r#"["kubectl", "--context", "{ctx}", "get", "pod"]"#,
            r#"["helm", "test", "{name}", "--kube-context", "{ctx}"]"#,
            r#"["sh", "-c", "kubectl --context \"$1\" get pod", "sh", "{ctx}"]"#,
        ] {
            assert!(c(ok).unwrap().actions[0].names_cluster(), "{ok}");
        }
        assert!(!c(r#"["open", "https://x.io/helmet"]"#).unwrap().actions[0].names_cluster());
    }

    #[test]
    fn a_placeholder_is_a_whole_argument() {
        let bad =
            |argv: &str| parse(&format!("[[actions]]\nname = \"a\"\nargv = {argv}\n")).is_err();
        assert!(
            bad(r#"["sh", "-c", "echo {name}"]"#),
            "never into shell text"
        );
        assert!(bad(r#"["kubectl", "pod/{name}"]"#) && bad(r#"["{name}"]"#) && bad("[]"));
        assert!(
            !bad(
                r#"["kubectl", "--context", "{ctx}", "-o", "jsonpath={.status.phase}", "{name}"]"#
            ),
            "other braces are the command's"
        );
    }

    #[test]
    fn values_replace_whole_arguments_and_never_become_options() {
        let of = |l: &[(&str, &str)]| -> BTreeMap<String, String> {
            l.iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect()
        };
        let argv = ["k", "--context", "{ctx}", "{name}", "x"].map(String::from);
        assert_eq!(
            fill(&argv, &of(&[("{ctx}", "a b;rm"), ("{name}", "web")])).unwrap(),
            ["k", "--context", "a b;rm", "web", "x"]
        );
        assert!(fill(
            &argv,
            &of(&[("{ctx}", "--kubeconfig=x"), ("{name}", "web")])
        )
        .is_err());
        let col = ["echo", "{col:Status}"].map(String::from);
        assert!(fill(&col, &of(&[])).unwrap_err().contains("Status"));
        assert_eq!(
            fill(&col, &of(&[("{col:Status}", "Up")])).unwrap(),
            ["echo", "Up"]
        );
    }

    #[test]
    fn a_column_is_a_label_or_an_annotation_never_a_secret_s() {
        let c = |s: &str| parse(&format!("[[columns]]\n{s}"));
        assert_eq!(
            c("res = \"v1/pods\"\nname = \"Équipe\"\nlabel = \"team\"\n")
                .unwrap()
                .columns
                .len(),
            1
        );
        assert!(c("res = \"v1/pods\"\nname = \"x\"\n").is_err());
        assert!(c("res = \"v1/secrets\"\nname = \"x\"\nannotation = \"a\"\n").is_err());
    }

    #[test]
    fn a_field_by_its_path() {
        let v = json!({"spec": {"node": "n1", "c": [{"image": "a"}, {"image": "b"}]}, "a": {"x.y/z": 2}});
        let of = |p: &str| cell(&v, &steps(p).unwrap());
        assert_eq!(of(".spec.node"), "n1");
        assert_eq!(of(".spec.c[*].image"), "a,b");
        assert_eq!(of(".spec.c[1].image"), "b");
        assert_eq!(of(".a['x.y/z']"), "2");
        assert_eq!(of(".none.of.it"), "");
        assert_eq!(of(".spec.c[?(@.image==\"b\")].image"), "b");
        assert_eq!(of(".spec.c[?(@.image=='z')].image"), "");
        for bad in [
            "",
            "spec",
            ".",
            ".a..b",
            ".a[",
            ".a[x]",
            "{.a}",
            ".a[?(@.b)]",
        ] {
            assert!(steps(bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn a_table_keeps_the_order_asked_and_drops_what_is_hidden() {
        let column = |name: &str| Shown {
            name: name.into(),
            r#type: "string".into(),
            priority: 1,
        };
        let mut page = TableResponse {
            rev: 1,
            total: 1,
            hidden: 0,
            scalable: false,
            unread: None,
            columns: ["Name", "Ready", "IP", "CPU"].map(column).into(),
            rows: vec![crate::tables::rows::Row {
                uid: "u".into(),
                name: "a".into(),
                namespace: None,
                cells: ["a", "1/1", "ip"].map(Value::from).into(),
                created: None,
                read_at: 0,
                resource_version: String::new(),
            }],
            complete: true,
            error: None,
            metrics: None,
        };
        let c = parse("[[tables]]\nres = \"v1/pods\"\nhide = [\"ready\"]\n[[tables]]\nres = \"v1/pods\"\nns = \"shop\"\norder = [\"cpu\", \"Name\"]\nhide = [\"IP\"]\n").unwrap();
        arrange(&mut page, &c.tables, "v1/pods", "shop");
        let names: Vec<_> = page
            .columns
            .iter()
            .map(|c| (c.name.as_str(), c.priority))
            .collect();
        assert_eq!(names, [("CPU", 0), ("Name", 0), ("Ready", 1)]);
        assert_eq!(page.rows[0].cells, [json!(null), json!("a"), json!("1/1")]);
        assert!(parse("[[tables]]\nres = \"v1/pods\"\nhide = [\"Name\"]\n").is_err());
    }

    #[test]
    fn keys_values_asked_aliases_and_jumps_are_checked_at_load() {
        let ok = |s: &str| parse(s).map(|_| ()).map_err(|e| format!("{e:#}"));
        let action = |more: &str| {
            format!("[[actions]]\nname = \"a\"\nargv = [\"echo\", \"{{branch}}\"]\n{more}\n")
        };
        assert_eq!(ok(&action("ask = [\"branch\"]\nkey = \"alt-b\"")), Ok(()));
        assert!(
            ok(&action("ask = [\"tag\"]")).is_err(),
            "asked and not used"
        );
        assert!(ok(&action("key = \"ctrl-d\"")).is_err(), "Kommand's own");
        let alias =
            "[[aliases]]\nname = \"bad\"\nres = \"v1/pods\"\nfaults = true\nkey = \"alt-b\"\n";
        assert_eq!(ok(alias), Ok(()));
        assert!(
            ok(&format!("{}{alias}", action("key = \"alt-b\""))).is_err(),
            "one key, one action"
        );
        let jump = |s: &str| {
            ok(&format!(
                "[[jumps]]\nfrom = \"a/v1/b\"\nto = \"v1/pods\"\n{s}\n"
            ))
        };
        assert_eq!(jump("labels = \"app={name}\""), Ok(()));
        assert_eq!(jump("name = \".spec.secretName\""), Ok(()));
        assert!(jump("").is_err() && jump("name = \"secret\"").is_err());
        assert!(ok("[thresholds]\ncpu = [95, 90]\n").is_err());
    }
}
