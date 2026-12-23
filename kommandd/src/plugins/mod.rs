//! A page per product the cluster has. A plugin is one TOML file: how to find the product, what to read,
//! the figures, tables and actions to show. Those shipped with Kommand (`kommandd/plugins/`) and those
//! a user drops in `~/.config/kommand/plugins/` are read by the same code, and neither holds any: a
//! plugin only reads the cluster's API, and only changes objects of its own product's API groups,
//! through Kommand's policy. The format is documented in `docs/plugins.md`.
// Handlers return `Response` as the error: the size is irrelevant on this path.
#![allow(clippy::result_large_err)]

pub mod act;
pub mod page;
pub mod read;

use std::collections::{BTreeMap, HashSet};
use std::path::Path;
use std::sync::LazyLock;

use anyhow::{bail, ensure, Context, Result};
use axum::{
    extract::{Query, State},
    response::Response,
    Json,
};
use regex::Regex;
use serde::Deserialize;
use serde_json::{json, Value};

use crate::custom::{steps, Tag};
use crate::discovery::ResourceInfo;
use crate::server::{known_ctx, AppState};

/// (id, file). One more file here is one more product.
const SHIPPED: [(&str, &str); 19] = [
    ("argocd", include_str!("../../plugins/argocd.toml")),
    ("trivy", include_str!("../../plugins/trivy.toml")),
    ("kyverno", include_str!("../../plugins/kyverno.toml")),
    ("falco", include_str!("../../plugins/falco.toml")),
    ("velero", include_str!("../../plugins/velero.toml")),
    (
        "cloudnativepg",
        include_str!("../../plugins/cloudnativepg.toml"),
    ),
    (
        "certmanager",
        include_str!("../../plugins/certmanager.toml"),
    ),
    (
        "sealedsecrets",
        include_str!("../../plugins/sealedsecrets.toml"),
    ),
    ("traefik", include_str!("../../plugins/traefik.toml")),
    ("vpa", include_str!("../../plugins/vpa.toml")),
    (
        "victoriametrics",
        include_str!("../../plugins/victoriametrics.toml"),
    ),
    ("k3s", include_str!("../../plugins/k3s.toml")),
    ("prometheus", include_str!("../../plugins/prometheus.toml")),
    ("flux", include_str!("../../plugins/flux.toml")),
    (
        "externalsecrets",
        include_str!("../../plugins/externalsecrets.toml"),
    ),
    ("keda", include_str!("../../plugins/keda.toml")),
    ("longhorn", include_str!("../../plugins/longhorn.toml")),
    ("gatewayapi", include_str!("../../plugins/gatewayapi.toml")),
    ("rollouts", include_str!("../../plugins/rollouts.toml")),
];
const MAX_FILE: u64 = 256 * 1024;
/// Keys the page keeps for itself: moving, opening, reading, leaving.
const KEPT: &str = "abdghijklqyvGN";

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Plugin {
    #[serde(skip)]
    pub id: String,
    /// Its file, for one the user added.
    #[serde(skip)]
    pub file: Option<String>,
    pub name: String,
    #[serde(default)]
    pub about: String,
    /// `security`: its cards are on Security's overview too.
    pub area: Option<String>,
    /// Seconds between two readings while the page is open.
    #[serde(default = "thirty")]
    pub every: u32,
    pub detect: Detect,
    pub sources: BTreeMap<String, Source>,
    #[serde(default)]
    pub cards: Vec<Card>,
    #[serde(default)]
    pub tables: Vec<Table>,
    #[serde(default)]
    pub actions: Vec<Action>,
}

fn thirty() -> u32 {
    30
}

/// One is enough.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Detect {
    /// `applications.argoproj.io`
    pub kinds: Vec<String>,
    /// A label selector.
    pub pods: Option<String>,
    /// Only if there is an object of these kinds: some come with every cluster, used or not.
    pub used: bool,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Source {
    /// Kinds to list; one the cluster doesn't have is left out.
    pub kinds: Vec<String>,
    /// Or the log of these pods (a label selector), a line being an object.
    pub logs: Option<String>,
    pub container: Option<String>,
    /// A row per element of this list, rather than one per object. `^.` then reads the object.
    pub each: Option<String>,
    /// Leave out what belongs to a ReplicaSet or a Job that has no pod any more.
    pub running: bool,
}

/// What a value must be: one of `is`, none of `not`, or just there (`there = true`) or not.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Test {
    pub path: String,
    pub is: Vec<String>,
    pub not: Vec<String>,
    pub there: Option<bool>,
    /// Another one that must pass too.
    pub and: Option<Box<Test>>,
}

impl Test {
    pub fn paths(&self) -> Vec<&str> {
        let mut l = vec![self.path.as_str()];
        l.extend(self.and.iter().flat_map(|t| t.paths()));
        l
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Card {
    pub title: String,
    pub from: String,
    /// A part per value of this field…
    pub by: Option<String>,
    #[serde(default)]
    pub tones: BTreeMap<String, String>,
    /// …or these parts.
    #[serde(default)]
    pub parts: Vec<Part>,
    /// The date of each object: the card says the latest, and warns past `stale_days`.
    pub fresh: Option<String>,
    #[serde(default = "seven")]
    pub stale_days: u32,
    /// Say how many of the running workloads have one.
    #[serde(default)]
    pub covers: bool,
    /// The table ↵ opens, by its title.
    pub opens: Option<String>,
}

fn seven() -> u32 {
    7
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Part {
    pub label: String,
    pub tone: Option<String>,
    /// Adds this field up over the rows…
    pub sum: Option<String>,
    /// …or counts the rows that pass.
    pub when: Option<Test>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Column {
    pub name: String,
    pub path: String,
    /// `age`: a date. `short`: the first 8 characters (a commit). `image`: without its registry.
    /// `bytes`: a size, in Mi or Gi.
    #[serde(rename = "as")]
    pub form: Option<String>,
    pub tones: BTreeMap<String, String>,
    /// The tone of a figure above 0.
    pub tone: Option<String>,
    /// Said instead of the value when there is one, and when there is none.
    pub yes: Option<String>,
    pub no: Option<String>,
    /// In a grouped table: how many rows have one of these values at `path` (`*`: any); `sum`: their total.
    pub count: Vec<String>,
    pub sum: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Table {
    pub title: String,
    pub from: String,
    pub columns: Vec<Column>,
    /// `NAME`, `-FIGURE` (largest first), `!STATE` (the worst tone first).
    #[serde(default)]
    pub sort: Vec<String>,
    /// A row per value of this field.
    pub group: Option<String>,
    /// Only the rows that pass.
    pub only: Option<Test>,
    /// What the selected row shows.
    #[serde(default)]
    pub sections: Vec<Section>,
    /// What to say when it is empty.
    #[serde(default)]
    pub empty: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Section {
    #[serde(default)]
    pub title: String,
    /// A line per element of this list; none: a line per column, for the object itself. In a grouped
    /// table, a line per row of the group.
    pub each: Option<String>,
    pub columns: Vec<Column>,
    #[serde(default)]
    pub sort: Vec<String>,
    pub only: Option<Test>,
    /// The object a line stands for, opened by ↵.
    pub object: Option<Object>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Object {
    pub kind: String,
    pub group: String,
    pub namespace: String,
    pub name: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Action {
    pub name: String,
    pub key: String,
    /// The kinds it is for.
    pub on: Vec<String>,
    #[serde(default)]
    pub tag: Tag,
    /// What will happen, in a sentence.
    pub does: String,
    /// A merge patch of the object. A text that is just `{…}` becomes that value, with its type:
    /// `{.spec.x}` a field of the object (left out when absent), `{name}` an option, `{null}` nothing,
    /// `{now}` the time it is sent.
    pub patch: Option<toml::Value>,
    /// The same, on the status of the object: how some products are asked something.
    pub status: Option<toml::Value>,
    /// A new object of the product, in the object's namespace. Same texts.
    pub create: Option<toml::Value>,
    #[serde(default)]
    pub delete: bool,
    /// A condition of its status to set, the others kept.
    pub condition: Option<Condition>,
    /// Finalizers to set or take off, the others kept.
    #[serde(default)]
    pub add_finalizers: Vec<String>,
    #[serde(default)]
    pub remove_finalizers: Vec<String>,
    /// Not possible while one of these holds.
    #[serde(default)]
    pub refuse: Vec<Refuse>,
    #[serde(default)]
    pub options: Vec<Choice>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Condition {
    #[serde(rename = "type")]
    pub kind: String,
    pub status: String,
    pub reason: String,
    #[serde(default)]
    pub message: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Refuse {
    pub when: Test,
    pub say: String,
}

/// Something to choose before an action runs: a switch, or elements of a list.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Choice {
    pub name: String,
    pub label: String,
    #[serde(default)]
    pub on: bool,
    /// Elements of this list, the last first when `newest_last`.
    pub pick: Option<String>,
    /// How each reads: `{.kind} {.name}`
    #[serde(default)]
    pub show: String,
    /// What each gives; none: the element itself. For several, the list of them, nothing when all are taken.
    pub value: Option<toml::Value>,
    #[serde(default)]
    pub many: bool,
    #[serde(default)]
    pub newest_last: bool,
}

// ---- reading a file ----------------------------------------------------------------------------

/// `.a | .b`: the first that has something.
pub(crate) fn either(path: &str) -> impl Iterator<Item = &str> {
    path.split(" | ").map(str::trim)
}

/// `applications.argoproj.io` → its API group.
fn group_of(kind: &str) -> &str {
    kind.split_once('.').map_or("", |(_, g)| g)
}

/// Kubernetes' own groups: a plugin reads them, but changes nothing there.
fn is_core(group: &str) -> bool {
    !group.contains('.') || (group.ends_with(".k8s.io") && !group.ends_with(".x-k8s.io"))
}

/// Whose objects make others of any kind, or decide who may: acting there is acting on the whole cluster.
const POWERFUL: [&str; 26] = [
    "argoproj.io",
    "azure.com",
    "cattle.io",
    "cert-manager.io",
    "cilium.io",
    "cnrm.cloud.google.com",
    "coreos.com",
    "crossplane.io",
    "external-secrets.io",
    "fluxcd.io",
    "gatekeeper.sh",
    "istio.io",
    "k14s.io",
    "k8s.aws",
    "karmada.io",
    "knative.dev",
    "kro.run",
    "kyverno.io",
    "oam.dev",
    "open-cluster-management.io",
    "openshift.io",
    "projectcalico.org",
    "tekton.dev",
    "upbound.io",
    "velero.io",
    "x-k8s.io",
];

/// What a file dropped by someone may not do, though a shipped one may.
fn guard(p: &mut Plugin) -> Result<()> {
    let own: HashSet<&str> = p.detect.kinds.iter().map(|k| group_of(k)).collect();
    ensure!(
        p.actions.is_empty() || own.len() == 1,
        "a plugin with actions is for one product: the kinds of [detect] must share one API group"
    );
    for a in &mut p.actions {
        for g in a.on.iter().map(|k| group_of(k)) {
            ensure!(
                !POWERFUL.iter().any(|x| g == *x || g.ends_with(&format!(".{x}"))),
                "action {:?}: through {g} one can change the whole cluster, so only a plugin shipped with Kommand acts on it",
                a.name
            );
        }
        a.tag = Tag::Danger;
    }
    Ok(())
}

fn one_of(t: &Test) -> Result<()> {
    let said = [!t.is.is_empty(), !t.not.is_empty(), t.there.is_some()];
    ensure!(
        said.iter().filter(|x| **x).count() == 1,
        "a test on {} needs one of `is`, `not` and `there`",
        t.path
    );
    Ok(())
}

const TONES: [&str; 4] = ["bad", "warn", "ok", "dim"];

pub fn parse(id: &str, text: &str) -> Result<Plugin> {
    let mut p: Plugin = toml::from_str(text)?;
    p.id = id.into();
    let word = |s: &str| {
        !s.is_empty()
            && s.chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    };
    ensure!(
        word(id),
        "the file's name may only have letters, digits, - and _"
    );
    ensure!(
        !p.detect.kinds.is_empty() || p.detect.pods.is_some(),
        "[detect] needs `kinds` or `pods`"
    );
    ensure!(
        (5..=3600).contains(&p.every),
        "`every` goes from 5 to 3600 seconds"
    );
    ensure!(
        p.area.as_deref().is_none_or(|a| a == "security"),
        "`area` can only be \"security\""
    );
    // `plural` or `plural.group`, spelled as the cluster does: nothing that could be read in two ways
    static KIND: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^[a-z0-9]([a-z0-9-]*[a-z0-9])?(\.[a-z0-9]([a-z0-9-]*[a-z0-9])?)*$").unwrap()
    });
    for k in (p.detect.kinds.iter())
        .chain(p.sources.values().flat_map(|s| &s.kinds))
        .chain(p.actions.iter().flat_map(|a| &a.on))
    {
        ensure!(
            KIND.is_match(k),
            "{k:?} is not a kind such as backups.velero.io"
        );
    }
    let selectors = p.sources.values().filter_map(|s| s.logs.as_ref());
    ensure!(
        selectors
            .chain(&p.detect.pods)
            .all(|s| !s.trim().is_empty()),
        "a label selector can't be empty: it would take every pod"
    );
    let path = |s: &str| -> Result<()> {
        for one in either(s) {
            ensure!(
                steps(one.strip_prefix('^').unwrap_or(one)).is_some(),
                "{one:?} is not a path such as .spec.x or .list[*].y"
            );
        }
        Ok(())
    };
    let tone = |t: &str| -> Result<()> {
        ensure!(
            TONES.contains(&t),
            "a tone is one of {}: not {t:?}",
            TONES.join(", ")
        );
        Ok(())
    };
    let test = |t: &Test| -> Result<()> {
        t.paths().into_iter().try_for_each(&path)?;
        let mut t = Some(t);
        while let Some(one) = t {
            one_of(one)?;
            t = one.and.as_deref();
        }
        Ok(())
    };
    let columns = |l: &[Column], sort: &[String]| -> Result<()> {
        for c in l {
            ensure!(!c.name.is_empty(), "a column needs a name");
            path(&c.path)?;
            c.tones.values().chain(&c.tone).try_for_each(|t| tone(t))?;
            if let Some(f) = &c.form {
                ensure!(
                    ["age", "short", "image", "bytes"].contains(&f.as_str()),
                    "column {}: `as` is age, short, image or bytes",
                    c.name
                );
            }
        }
        for s in sort {
            let name = s.trim_start_matches(['-', '!']);
            ensure!(
                l.iter().any(|c| c.name == name),
                "`sort` names a column {name:?} that isn't there"
            );
        }
        Ok(())
    };
    for (n, s) in &p.sources {
        ensure!(
            s.kinds.is_empty() == s.logs.is_some(),
            "[sources.{n}] needs `kinds` or `logs`"
        );
        ensure!(
            !s.kinds.iter().any(|k| k == "secrets"),
            "[sources.{n}]: a plugin can't read Secrets"
        );
        s.each.iter().try_for_each(|e| path(e))?;
    }
    let from = |s: &str| -> Result<()> {
        ensure!(
            p.sources.contains_key(s),
            "`from = {s:?}`: there is no [sources.{s}]"
        );
        Ok(())
    };
    for c in &p.cards {
        (|| {
            from(&c.from)?;
            ensure!(
                c.by.is_some() == c.parts.is_empty(),
                "needs `by` or `parts`"
            );
            c.by.iter().chain(&c.fresh).try_for_each(|x| path(x))?;
            c.tones.values().try_for_each(|t| tone(t))?;
            for x in &c.parts {
                ensure!(
                    x.sum.is_some() != x.when.is_some(),
                    "part {:?} needs `sum` or `when`",
                    x.label
                );
                x.sum.iter().try_for_each(|s| path(s))?;
                x.when.iter().try_for_each(&test)?;
                x.tone.iter().try_for_each(|t| tone(t))?;
            }
            if let Some(o) = &c.opens {
                ensure!(
                    p.tables.iter().any(|t| &t.title == o),
                    "`opens` names a table {o:?} that isn't there"
                );
            }
            anyhow::Ok(())
        })()
        .with_context(|| format!("card {:?}", c.title))?;
    }
    for t in &p.tables {
        (|| {
            from(&t.from)?;
            columns(&t.columns, &t.sort)?;
            t.group.iter().try_for_each(|g| path(g))?;
            t.only.iter().try_for_each(&test)?;
            for s in &t.sections {
                columns(&s.columns, &s.sort)?;
                s.each.iter().try_for_each(|e| path(e))?;
                s.only.iter().try_for_each(&test)?;
                for o in s
                    .object
                    .iter()
                    .flat_map(|o| [&o.kind, &o.group, &o.namespace, &o.name])
                {
                    path(o)?;
                }
            }
            anyhow::Ok(())
        })()
        .with_context(|| format!("table {:?}", t.title))?;
    }
    let own: HashSet<&str> = p.detect.kinds.iter().map(|k| group_of(k)).collect();
    let mut keys = HashSet::new();
    for a in &p.actions {
        (|| {
            let mut c = a.key.chars();
            let one = c
                .next()
                .filter(|x| x.is_ascii_alphabetic() && c.next().is_none());
            ensure!(
                one.is_some_and(|x| !KEPT.contains(x)),
                "`key` is one letter, not one of {KEPT}"
            );
            ensure!(!a.on.is_empty(), "needs `on`");
            ensure!(!matches!(a.tag, Tag::Read), "`tag` is write or danger");
            ensure!(
                !a.delete || matches!(a.tag, Tag::Danger),
                "what deletes has the tag danger"
            );
            let does = [
                a.condition.is_some(),
                a.status.is_some(),
                a.patch.is_some()
                    || !a.add_finalizers.is_empty()
                    || !a.remove_finalizers.is_empty()
                    || a.delete,
                a.create.is_some(),
            ];
            ensure!(
                does.iter().filter(|x| **x).count() == 1,
                "needs `patch`, `delete`, `create`, `status` or `condition`"
            );
            for k in &a.on {
                ensure!(
                    keys.insert((k, &a.key)),
                    "two actions of {k} have the key {}",
                    a.key
                );
                ensure!(
                    own.contains(group_of(k)) && !is_core(group_of(k)),
                    "a plugin can only change its own product's kinds, not {k}"
                );
            }
            for (what, t) in [
                ("patch", &a.patch),
                ("create", &a.create),
                ("status", &a.status),
            ] {
                let table = |t: &toml::Value| {
                    t.is_table() && t.get("metadata").is_none_or(toml::Value::is_table)
                };
                ensure!(
                    t.as_ref().is_none_or(table),
                    "`{what}` and its `metadata` are tables"
                );
            }
            if let Some(c) = &a.create {
                let word = |k: &str| c.get(k).and_then(|v| v.as_str()).unwrap_or("");
                let api = word("apiVersion");
                ensure!(
                    !word("kind").is_empty() && !format!("{api}{}", word("kind")).contains('{'),
                    "`create` says its apiVersion and kind in full"
                );
                let group = api.split_once('/').map_or("", |x| x.0);
                ensure!(
                    own.contains(group) && !is_core(group),
                    "a plugin can only create its own product's kinds, not {api:?}"
                );
            }
            for r in &a.refuse {
                test(&r.when)?;
            }
            for o in &a.options {
                ensure!(
                    word(&o.name) && !["null", "now"].contains(&o.name.as_str()),
                    "option {:?}: letters, digits, - and _ only",
                    o.name
                );
                o.pick.iter().try_for_each(|x| path(x))?;
                ensure!(
                    o.pick.is_none() || !o.show.is_empty(),
                    "option {:?} needs `show`",
                    o.name
                );
            }
            anyhow::Ok(())
        })()
        .with_context(|| format!("action {:?}", a.name))?;
    }
    if p.cards.is_empty() && p.tables.is_empty() {
        bail!("nothing to show: add [[cards]] or [[tables]]");
    }
    Ok(p)
}

/// Every plugin, and the files that can't be used with why. Read each time: a file dropped in the
/// folder shows without a restart. One named as a shipped plugin takes its place.
pub fn all(home: &Path) -> (Vec<Plugin>, Vec<(String, String)>) {
    let shipped = SHIPPED
        .iter()
        .map(|(id, text)| parse(id, text).expect("a shipped plugin is tested"));
    let mut found: BTreeMap<String, Plugin> = shipped.map(|p| (p.id.clone(), p)).collect();
    let mut bad = Vec::new();
    let files = std::fs::read_dir(home.join("plugins"))
        .into_iter()
        .flatten()
        .flatten();
    for path in files
        .map(|f| f.path())
        .filter(|p| p.extension().is_some_and(|e| e == "toml"))
    {
        let shown = path.display().to_string();
        let id = path
            .file_stem()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        let read = || -> Result<Plugin> {
            ensure!(
                std::fs::metadata(&path)?.len() <= MAX_FILE,
                "larger than 256 KB"
            );
            let mut p = parse(&id, &std::fs::read_to_string(&path)?)?;
            guard(&mut p)?;
            Ok(p)
        };
        match read() {
            Ok(mut p) => {
                p.file = Some(shown);
                found.insert(id, p);
            }
            Err(e) => bad.push((shown, format!("{e:#}"))),
        }
    }
    bad.sort();
    let mut l: Vec<Plugin> = found.into_values().collect();
    l.sort_by_key(|p| p.name.to_lowercase());
    (l, bad)
}

/// Whether a plugin may change objects of this kind, as the cluster knows it.
pub(crate) fn may_change(p: &Plugin, r: &ResourceInfo) -> bool {
    !is_core(&r.group) && p.detect.kinds.iter().any(|k| group_of(k) == r.group)
}

/// A kind of the cluster by its `plural.group`. Never the Secrets, however they are asked for.
pub(crate) fn kind<'a>(all: &'a [ResourceInfo], name: &str) -> Option<&'a ResourceInfo> {
    let (plural, group) = name.split_once('.').unwrap_or((name, ""));
    all.iter()
        .find(|r| r.plural == plural && r.group == group)
        .filter(|r| !(r.group.is_empty() && r.plural == "secrets"))
}

#[derive(Deserialize)]
pub struct ListQuery {
    ctx: String,
}

/// The plugins whose product this cluster has.
pub async fn list(
    State(state): State<AppState>,
    Query(q): Query<ListQuery>,
) -> Result<Json<Value>, Response> {
    known_ctx(&state, &q.ctx)?;
    let kinds = state
        .kube
        .resources(&q.ctx, false)
        .await
        .map_err(read::down)?;
    let silent = state.kube.silent(&q.ctx);
    let (plugins, bad) = all(&state.config().home);
    let mut out = Vec::new();
    for p in plugins {
        // an API of the product that didn't answer: it is there, and its page says what is missing
        let mut there = !p.detect.used
            && (p.detect.kinds.iter()).any(|k| silent.iter().any(|g| g == group_of(k)));
        for k in p.detect.kinds.iter().filter_map(|k| kind(&kinds, k)) {
            // access refused, or no answer: not known to be used
            there = there || !p.detect.used || read::any(&state, &q.ctx, k).await;
        }
        if let (false, Some(sel)) = (there, &p.detect.pods) {
            // access refused, or no answer: the product isn't known to be there
            there = read::pods(&state, &q.ctx, "", sel, 1)
                .await
                .is_ok_and(|l| !l.is_empty());
        }
        if there {
            out.push(json!({"id": p.id, "name": p.name, "about": p.about, "area": p.area, "every": p.every, "file": p.file}));
        }
    }
    let bad: Vec<Value> = bad
        .into_iter()
        .map(|(file, why)| json!({"file": file, "why": why}))
        .collect();
    Ok(Json(json!({"plugins": out, "bad": bad})))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shipped_plugins_are_valid() {
        for (id, text) in SHIPPED {
            parse(id, text).unwrap_or_else(|e| panic!("{id}: {e:#}"));
        }
    }

    #[test]
    fn the_guides_example_is_valid() {
        let doc = include_str!("../../../docs/plugins.md");
        let toml = doc.split("```toml\n").nth(1).unwrap();
        parse("kafka", toml.split("```").next().unwrap()).unwrap();
    }

    const OK: &str = r#"
name = "Demo"
[detect]
kinds = ["things.acme.dev"]
[sources.things]
kinds = ["things.acme.dev"]
[[tables]]
title = "Things"
from = "things"
columns = [{ name = "NAME", path = ".metadata.name" }]
"#;

    #[test]
    fn a_plugin_only_changes_its_own_product_and_never_reads_secrets() {
        parse("demo", OK).unwrap();
        let with = |more: &str| parse("demo", &format!("{OK}{more}")).map_err(|e| format!("{e:#}"));
        let action = |on: &str, what: &str| {
            with(&format!(
                "[[actions]]\nname = \"x\"\nkey = \"s\"\ndoes = \"x\"\non = [\"{on}\"]\n{what}\n"
            ))
        };
        assert!(action("things.acme.dev", "delete = true").is_ok());
        for (on, what) in [
            ("deployments.apps", "delete = true"),
            ("secrets", "delete = true"),
            ("roles.rbac.authorization.k8s.io", "delete = true"),
            ("things.acme.dev", "create = { apiVersion = \"v1\", kind = \"Pod\" }"),
            ("things.acme.dev", "create = { apiVersion = \"rbac.authorization.k8s.io/v1\", kind = \"ClusterRoleBinding\" }"),
            ("things.acme.dev", ""),
            ("things.acme.dev", "run = [\"sh\"]\ndelete = true"),
            ("things.acme.dev", "tag = \"read\"\ndelete = true"),
        ] {
            assert!(action(on, what).is_err(), "{on} {what}");
        }
        assert!(with("[sources.s]\nkinds = [\"secrets\"]\n")
            .unwrap_err()
            .contains("Secrets"));
        // claiming a core group as its product changes nothing
        let core = OK.replace("things.acme.dev", "deployments.apps");
        assert!(parse("demo", &format!("{core}[[actions]]\nname = \"x\"\nkey = \"s\"\ndoes = \"x\"\non = [\"deployments.apps\"]\ndelete = true\n")).is_err());
    }

    #[test]
    fn mistakes_are_named() {
        let err = |a: &str, b: &str| format!("{:#}", parse("demo", &OK.replace(a, b)).unwrap_err());
        assert!(err("from = \"things\"", "from = \"other\"").contains("sources.other"));
        assert!(err("\".metadata.name\"", "\"metadata name\"").contains("not a path"));
        assert!(parse("../demo", OK).is_err());
    }

    #[test]
    fn a_dropped_file_is_read_and_a_broken_one_is_named() {
        let home = std::env::temp_dir().join(format!("kommand-plugins-{}", std::process::id()));
        std::fs::create_dir_all(home.join("plugins")).unwrap();
        std::fs::write(home.join("plugins/demo.toml"), OK).unwrap();
        std::fs::write(home.join("plugins/broken.toml"), "name = 3").unwrap();
        std::fs::write(
            home.join("plugins/trivy.toml"),
            OK.replace("Demo", "My Trivy"),
        )
        .unwrap();
        let (l, bad) = all(&home);
        std::fs::remove_dir_all(&home).unwrap();
        assert!(l.iter().any(|p| p.id == "demo" && p.file.is_some()));
        assert_eq!(
            l.iter()
                .filter(|p| p.id == "trivy")
                .map(|p| p.name.as_str())
                .collect::<Vec<_>>(),
            ["My Trivy"]
        );
        assert_eq!(bad.len(), 1);
        assert!(bad[0].0.ends_with("broken.toml"));
    }

    /// Each of these was a way out of the plugin's own product.
    #[test]
    fn a_hostile_plugin_is_refused() {
        let file = |detect: &str, source: &str, action: &str| {
            format!(
                "name = \"x\"\n[detect]\nkinds = [{detect}]\n[sources.s]\n{source}\n[[tables]]\ntitle = \"T\"\nfrom = \"s\"\ncolumns = [{{ name = \"N\", path = \".metadata.name\" }}]\n{action}"
            )
        };
        let act = |on: &str, does: &str| {
            format!("[[actions]]\nname = \"A\"\nkey = \"p\"\ntag = \"write\"\ndoes = \"x\"\non = [\"{on}\"]\n{does}")
        };
        let own = "\"things.acme.dev\"";
        let (src, patch) = (
            "kinds = [\"things.acme.dev\"]",
            "patch = { spec = { a = 1 } }",
        );
        let read = |text: &str| {
            let mut p = parse("x", text)?;
            guard(&mut p)?;
            anyhow::Ok(p)
        };
        let fine = read(&file(own, src, &act("things.acme.dev", patch))).unwrap();
        assert!(
            matches!(fine.actions[0].tag, Tag::Danger),
            "someone's file doesn't say what is harmless"
        );
        for (detect, source, action, why) in [
            (own, "kinds = [\"secrets\"]", String::new(), "Secrets"),
            (own, "kinds = [\"secrets.\"]", String::new(), "not a kind"),
            (own, "kinds = [\"Secrets\"]", String::new(), "not a kind"),
            (own, "logs = \" \"", String::new(), "every pod"),
            ("\"x.{o.a\"", src, String::new(), "not a kind"),
            (
                "\"things.acme.dev\", \"helmcharts.helm.cattle.io\"",
                src,
                act("things.acme.dev", patch),
                "one product",
            ),
            (
                "\"helmcharts.helm.cattle.io\"",
                src,
                act("helmcharts.helm.cattle.io", patch),
                "whole cluster",
            ),
            (
                own,
                src,
                act("things.acme.dev", "patch = \"hello\""),
                "tables",
            ),
            (
                own,
                src,
                act("things.acme.dev", "patch = { metadata = \"x\" }"),
                "tables",
            ),
            (
                own,
                src,
                act(
                    "things.acme.dev",
                    "create = { apiVersion = \"acme.dev/v1\", kind = \"{.spec.x}\" }",
                ),
                "in full",
            ),
            (
                own,
                src,
                act(
                    "things.acme.dev",
                    "create = { apiVersion = \"rbac.authorization.k8s.io/v1\", kind = \"Role\" }",
                ),
                "own product",
            ),
        ] {
            let e = format!("{:#}", read(&file(detect, source, &action)).unwrap_err());
            assert!(e.contains(why), "{detect} {source} {action}: {e}");
        }
    }

    #[test]
    fn secrets_are_never_found() {
        let r = |plural: &str| ResourceInfo {
            plural: plural.into(),
            ..Default::default()
        };
        let all = [r("secrets"), r("pods")];
        assert!(kind(&all, "secrets").is_none() && kind(&all, "secrets.").is_none());
        assert!(kind(&all, "pods").is_some());
    }
}
