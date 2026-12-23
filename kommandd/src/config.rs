//! `kommandd.toml` parsing. The daemon only ever listens on loopback.

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock};

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};

use crate::custom;

pub const DEFAULT_LISTEN: &str = "127.0.0.1:47390";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Mode {
    ReadOnly,
    Normal,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Confirm {
    Normal,
    Strict,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ClusterSettings {
    pub mode: Option<Mode>,
    pub confirm: Option<Confirm>,
    pub prod: Option<bool>,
    /// Optional history: `namespace/service:port` or `http://host:port`.
    pub prometheus: Option<String>,
    /// The sealed-secrets controller to trust, `namespace/service`, instead of finding it.
    pub sealed_secrets: Option<String>,
    /// The theme shown while this cluster is.
    pub theme: Option<String>,
}

/// `[debug]`: what a node's debug pod gets, and whether a pod's debug container sees its volumes.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct DebugSettings {
    pub cpu: Option<String>,
    pub memory: Option<String>,
    /// Secrets of the namespace the pod is made in, for a private registry.
    pub pull_secrets: Vec<String>,
    pub volumes: bool,
}

/// When the history is recorded.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Record {
    /// As long as kommandd runs, for the contexts looked at in the last week.
    #[default]
    Always,
    /// Only while a view of the context is open.
    WhileOpen,
    Off,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields, default)]
pub struct HistorySettings {
    pub record: Record,
    /// Retention, in days.
    pub days: u32,
    /// Bound of the file, in MB: the oldest changes go first.
    pub max_mb: u32,
    /// Read the commits of the repositories Argo CD deploys from, with the user's own git.
    pub git: bool,
}

impl Default for HistorySettings {
    fn default() -> Self {
        HistorySettings {
            record: Record::Always,
            days: 14,
            max_mb: 256,
            git: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    pub listen: SocketAddr,
    pub home: PathBuf,
    pub clusters: BTreeMap<String, ClusterSettings>,
    pub actions: Vec<custom::Action>,
    pub columns: Vec<custom::Column>,
    pub tables: Vec<custom::Layout>,
    pub aliases: Vec<custom::Alias>,
    pub jumps: Vec<custom::Jump>,
    pub thresholds: custom::Thresholds,
    pub debug: DebugSettings,
    pub history: HistorySettings,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Raw {
    listen: Option<String>,
    home: Option<PathBuf>,
    #[serde(default)]
    clusters: BTreeMap<String, ClusterSettings>,
    #[serde(default)]
    pub(crate) actions: Vec<custom::Action>,
    #[serde(default)]
    pub(crate) columns: Vec<custom::Column>,
    #[serde(default)]
    pub(crate) tables: Vec<custom::Layout>,
    #[serde(default)]
    pub(crate) aliases: Vec<custom::Alias>,
    #[serde(default)]
    pub(crate) jumps: Vec<custom::Jump>,
    #[serde(default)]
    pub(crate) thresholds: custom::Thresholds,
    #[serde(default)]
    debug: DebugSettings,
    #[serde(default)]
    history: HistorySettings,
}

/// Default app home: `~/.config/kommand` (kept short on purpose).
pub fn default_home() -> PathBuf {
    let base = std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_default();
    base.join(".config").join("kommand")
}

/// Default config file: `<home>/kommandd/kommandd.toml`.
pub fn default_path() -> PathBuf {
    default_home().join("kommandd").join("kommandd.toml")
}

pub fn parse(text: &str) -> Result<Config> {
    let raw: Raw = toml::from_str(text).context("invalid kommandd.toml")?;
    let listen: SocketAddr = raw
        .listen
        .as_deref()
        .unwrap_or(DEFAULT_LISTEN)
        .parse()
        .context("`listen` must be an ip:port address")?;
    if !(listen.ip().is_ipv4() && listen.ip().is_loopback()) {
        bail!("`listen` must be on 127.0.0.1 (got {listen}): kommandd only listens locally");
    }
    custom::validate(&raw)?;
    for (k, v) in [("cpu", &raw.debug.cpu), ("memory", &raw.debug.memory)] {
        if let Some(q) = v.as_ref().filter(|q| crate::metrics::quantity(q).is_none()) {
            bail!("[debug]: {k} is written as Kubernetes does, \"200m\" or \"256Mi\" (got {q:?})");
        }
    }
    for (ctx, c) in &raw.clusters {
        if let Some(p) = &c.prometheus {
            crate::metrics::prometheus(p).map_err(|m| anyhow::anyhow!("[clusters.{ctx}] {m}"))?;
        }
        if c.sealed_secrets
            .as_deref()
            .is_some_and(|s| crate::seal::split(s).is_none())
        {
            bail!("[clusters.{ctx}]: sealed_secrets is written \"namespace/service\"");
        }
    }
    let h = &raw.history;
    if !(1..=365).contains(&h.days) || !(16..=4096).contains(&h.max_mb) {
        bail!("[history]: `days` goes from 1 to 365, `max_mb` from 16 to 4096");
    }
    Ok(Config {
        listen,
        home: raw.home.unwrap_or_else(default_home),
        clusters: raw.clusters,
        actions: raw.actions,
        columns: raw.columns,
        tables: raw.tables,
        aliases: raw.aliases,
        jumps: raw.jumps,
        thresholds: raw.thresholds,
        debug: raw.debug,
        history: raw.history,
    })
}

/// Load the config; a missing file means defaults.
pub fn load(path: &Path) -> Result<Config> {
    match std::fs::read_to_string(path) {
        Ok(text) => parse(&text).with_context(|| path.display().to_string()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => parse(""),
        Err(e) => Err(e).with_context(|| format!("reading {}", path.display())),
    }
}

/// The configuration in use, which the settings page changes while kommandd runs.
pub struct Live {
    now: RwLock<Arc<Config>>,
    /// None in tests that never write.
    pub path: Option<PathBuf>,
    /// One change at a time: each reads the file, then writes it whole.
    pub writing: Mutex<()>,
}

impl Live {
    pub fn new(cfg: Config) -> Arc<Live> {
        Live::at(cfg, None)
    }

    pub fn at(cfg: Config, path: Option<PathBuf>) -> Arc<Live> {
        Arc::new(Live {
            now: RwLock::new(Arc::new(cfg)),
            path,
            writing: Mutex::default(),
        })
    }

    pub fn get(&self) -> Arc<Config> {
        self.now.read().unwrap().clone()
    }

    pub fn set(&self, cfg: Config) {
        *self.now.write().unwrap() = Arc::new(cfg);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The example people copy: it must be one kommandd takes, with what it leaves commented out.
    #[test]
    fn the_documented_example_is_taken() {
        let doc = include_str!("../../docs/configuration.md");
        let from = doc.find("```toml\nlisten").unwrap() + 8;
        let text = &doc[from..from + doc[from..].find("```").unwrap()];
        parse(text).unwrap();
        let more = text
            .replace("# ask =", "ask =")
            .replace("\"{name}\"]\ntag", "\"{name}\", \"{branch}\"]\ntag")
            .replace("# background =", "background =")
            .replace("# ns =", "ns =")
            .replace("# theme =", "theme =");
        parse(&more).unwrap();
    }

    #[test]
    fn config_rejects_non_loopback() {
        let err = parse("listen = \"0.0.0.0:47390\"").unwrap_err();
        assert!(err.to_string().contains("127.0.0.1"), "{err}");
        assert!(parse("listen = \"[::1]:47390\"").is_err());
    }

    #[test]
    fn config_defaults() {
        let c = parse("").unwrap();
        assert_eq!(c.listen, "127.0.0.1:47390".parse().unwrap());
        assert!(c.clusters.is_empty());
    }

    #[test]
    fn config_cluster_settings() {
        let c =
            parse("[clusters.prod-eu]\nmode = \"read-only\"\nconfirm = \"strict\"\nprod = true\n")
                .unwrap();
        let s = &c.clusters["prod-eu"];
        assert_eq!(s.mode, Some(Mode::ReadOnly));
        assert_eq!(s.confirm, Some(Confirm::Strict));
        assert_eq!(s.prod, Some(true));
    }

    #[test]
    fn config_prometheus_is_checked_at_load() {
        let of = |p: &str| parse(&format!("[clusters.a]\nprometheus = \"{p}\"\n"));
        assert!(of("monitoring/prometheus:9090").is_ok());
        let e = of("prometheus").unwrap_err().to_string();
        assert!(
            e.contains("[clusters.a]") && e.contains("namespace/service:port"),
            "{e}"
        );
    }

    #[test]
    fn config_history() {
        let h = parse("").unwrap().history;
        assert_eq!((h.record, h.days, h.git), (Record::Always, 14, true));
        let h = parse("[history]\nrecord = \"while-open\"\ndays = 3\n")
            .unwrap()
            .history;
        assert_eq!((h.record, h.days, h.max_mb), (Record::WhileOpen, 3, 256));
        assert!(parse("[history]\ndays = 0\n").is_err());
    }

    #[test]
    fn missing_file_gives_defaults() {
        let c = load(Path::new("/nonexistent/kommandd.toml")).unwrap();
        assert_eq!(c.listen.port(), 47390);
    }
}
