//! Kubeconfig contexts and per-context clients. Everything goes through the
//! user's own kubeconfig (merged files, exec auth plugins): nothing is installed.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use anyhow::{anyhow, Context, Result};
use kube::config::{KubeConfigOptions, Kubeconfig};
use serde::Serialize;

use crate::discovery::{self, ResourceInfo};

pub const PROBE_TIMEOUT: Duration = Duration::from_secs(5);
/// How long a probe result answers `/v1/clusters` before a background probe
/// refreshes it.
pub const PROBE_TTL: Duration = Duration::from_secs(10);
/// TCP connect ceiling for every client. kube's default (30 s) would leave a
/// blackholed cluster to the 20 s discovery cap; a refused port fails at once.
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
pub const DISCOVERY_TTL: Duration = Duration::from_secs(300);
/// When a group did not answer, it is asked again sooner.
const PARTIAL_TTL: Duration = Duration::from_secs(60);
pub const DISCOVERY_TIMEOUT: Duration = Duration::from_secs(20);

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct ClusterStatus {
    pub reachable: bool,
    pub version: Option<String>,
    /// Plain sentence for the UI.
    pub message: Option<String>,
    /// Original error text, one key away in the UI.
    pub raw: Option<String>,
}

type ResourceCache = Mutex<HashMap<String, (Instant, Arc<Vec<ResourceInfo>>)>>;

/// The last probe of a context, and whether a background probe is running.
struct Probed {
    at: Instant,
    status: ClusterStatus,
    refreshing: bool,
}

pub struct Kube {
    /// Read again when a context is renamed or removed from here.
    kubeconfig: RwLock<Kubeconfig>,
    /// With what tells one server from another: its address and certificate authority.
    clients: Mutex<HashMap<String, (kube::Client, String)>>,
    resources: ResourceCache,
    /// Per context, the API groups that did not answer the last discovery.
    silent: Mutex<HashMap<String, Vec<String>>>,
    probes: Mutex<HashMap<String, Probed>>,
    probe_ttl: Duration,
}

/// Cache key of `client_once`.
fn once(ctx: &str) -> String {
    format!("{ctx}\0once")
}

impl Kube {
    /// Read `KUBECONFIG` / `~/.kube/config` (merged).
    pub fn from_kubeconfig() -> Result<Kube> {
        let kc = Kubeconfig::read().context("reading the kubeconfig")?;
        Ok(Kube::new(kc))
    }

    pub fn from_kubeconfig_yaml(yaml: &str) -> Result<Kube> {
        let kc = Kubeconfig::from_yaml(yaml).context("invalid kubeconfig")?;
        Ok(Kube::new(kc))
    }

    /// The kubeconfig as it is now on disk; what was kept of `gone` is forgotten.
    pub fn reload(&self, gone: &str) -> Result<()> {
        *self.kubeconfig.write().unwrap() = Kubeconfig::read().context("reading the kubeconfig")?;
        self.clients
            .lock()
            .unwrap()
            .retain(|k, _| k != gone && *k != once(gone));
        self.resources.lock().unwrap().remove(gone);
        self.probes.lock().unwrap().remove(gone);
        Ok(())
    }

    /// No contexts at all (missing kubeconfig, tests).
    pub fn empty() -> Kube {
        Kube::new(Kubeconfig::default())
    }

    /// From an already loaded (possibly edited) kubeconfig.
    pub fn new(kubeconfig: Kubeconfig) -> Kube {
        Kube {
            kubeconfig: RwLock::new(kubeconfig),
            clients: Mutex::new(HashMap::new()),
            resources: Mutex::new(HashMap::new()),
            silent: Mutex::new(HashMap::new()),
            probes: Mutex::new(HashMap::new()),
            probe_ttl: PROBE_TTL,
        }
    }

    /// Another probe cache lifetime (tests).
    pub fn with_probe_ttl(mut self, ttl: Duration) -> Kube {
        self.probe_ttl = ttl;
        self
    }

    pub fn contexts(&self) -> Vec<String> {
        self.kubeconfig
            .read()
            .unwrap()
            .contexts
            .iter()
            .map(|c| c.name.clone())
            .collect()
    }

    /// A kubeconfig to put before the user's own: `ctx` and `ns` are the ones in use, and every context is
    /// named again, so that a later `kubectl config` changes contexts and namespaces here and not in theirs.
    /// Names only: clusters and credentials stay in their files, where kubectl changes them.
    pub fn overlay(&self, ctx: &str, ns: &str) -> serde_json::Value {
        let kubeconfig = self.kubeconfig.read().unwrap();
        let contexts = kubeconfig.contexts.iter().filter_map(|c| {
            let x = c.context.as_ref()?;
            let ns = match c.name == ctx && !ns.is_empty() {
                true => Some(ns),
                false => x.namespace.as_deref(),
            };
            let mut o = serde_json::json!({"cluster": x.cluster});
            if let Some(u) = &x.user {
                o["user"] = u.as_str().into();
            }
            if let Some(n) = ns {
                o["namespace"] = n.into();
            }
            Some(serde_json::json!({"name": c.name, "context": o}))
        });
        serde_json::json!({"apiVersion": "v1", "kind": "Config", "current-context": ctx, "contexts": contexts.collect::<Vec<_>>()})
    }

    pub fn current(&self) -> Option<String> {
        self.kubeconfig.read().unwrap().current_context.clone()
    }

    /// Client for a context, built once and cached (clones share the connection pool).
    pub async fn client(&self, ctx: &str) -> Result<kube::Client> {
        Ok(self.client_at(ctx).await?.0)
    }

    /// Likewise, with what tells its server from another.
    pub async fn client_at(&self, ctx: &str) -> Result<(kube::Client, String)> {
        self.build(ctx, ctx.to_string(), true).await
    }

    /// Likewise, but an answer is an answer: kube retries 429 and 503 for minutes by
    /// default, which would hide a PodDisruptionBudget's refusal or a metrics-server down.
    pub async fn client_once(&self, ctx: &str) -> Result<kube::Client> {
        Ok(self.build(ctx, once(ctx), false).await?.0)
    }

    async fn build(&self, ctx: &str, key: String, retry: bool) -> Result<(kube::Client, String)> {
        if let Some(c) = self.clients.lock().unwrap().get(&key) {
            return Ok(c.clone());
        }
        let made = self.connect(ctx, retry).await?;
        let mut guard = self.clients.lock().unwrap();
        Ok(guard.entry(key).or_insert(made).clone())
    }

    /// A new client in place of the cached one: after a network cut its pool may hold connections that
    /// are dead and don't say so.
    pub async fn reconnect(&self, ctx: &str) -> Result<kube::Client> {
        let made = self.connect(ctx, true).await?;
        let mut guard = self.clients.lock().unwrap();
        guard.remove(&once(ctx));
        guard.insert(ctx.to_string(), made.clone());
        Ok(made.0)
    }

    async fn connect(&self, ctx: &str, retry: bool) -> Result<(kube::Client, String)> {
        let kubeconfig = self.kubeconfig.read().unwrap().clone();
        if !kubeconfig.contexts.iter().any(|c| c.name == ctx) {
            return Err(anyhow!("unknown context: {ctx}"));
        }
        let opts = KubeConfigOptions {
            context: Some(ctx.to_string()),
            ..Default::default()
        };
        let mut cfg = kube::Config::from_custom_kubeconfig(kubeconfig, &opts)
            .await
            .with_context(|| format!("configuration of the context {ctx}"))?;
        cfg.connect_timeout = Some(CONNECT_TIMEOUT);
        cfg.default_retry = retry;
        let at = format!("{}\n{:?}", cfg.cluster_url, cfg.root_cert);
        Ok((kube::Client::try_from(cfg)?, at))
    }

    /// Discovered resources of a context, cached for 5 min (`refresh` bypasses).
    pub async fn resources(&self, ctx: &str, refresh: bool) -> Result<Arc<Vec<ResourceInfo>>> {
        if !refresh {
            if let Some((at, l)) = self.resources.lock().unwrap().get(ctx) {
                let whole = self.silent(ctx).is_empty();
                if at.elapsed() < if whole { DISCOVERY_TTL } else { PARTIAL_TTL } {
                    return Ok(l.clone());
                }
            }
        }
        // one API that is down answers 503: retried, it would take the whole cluster with it
        let client = self.client_once(ctx).await?;
        let (list, silent) = tokio::time::timeout(DISCOVERY_TIMEOUT, discovery::list(&client))
            .await
            .map_err(|_| anyhow!("timed out while discovering the API"))??;
        self.silent.lock().unwrap().insert(ctx.to_string(), silent);
        let list = Arc::new(list);
        self.resources
            .lock()
            .unwrap()
            .insert(ctx.to_string(), (Instant::now(), list.clone()));
        Ok(list)
    }

    /// The API groups that did not answer when the kinds were read: what they hold is unknown, not absent.
    pub fn silent(&self, ctx: &str) -> Vec<String> {
        let l = self.silent.lock().unwrap();
        l.get(ctx).cloned().unwrap_or_default()
    }

    /// A context's status for `/v1/clusters`, without making the caller wait on
    /// a dead cluster more than once: a probe under `PROBE_TTL` old answers as
    /// is; an older one answers at once while one background probe refreshes
    /// it; with none yet, probes now (5 s ceiling).
    pub async fn status(self: &Arc<Self>, ctx: &str) -> ClusterStatus {
        {
            let mut probes = self.probes.lock().unwrap();
            if let Some(p) = probes.get_mut(ctx) {
                if p.at.elapsed() >= self.probe_ttl && !p.refreshing {
                    p.refreshing = true;
                    let (me, ctx) = (self.clone(), ctx.to_string());
                    tokio::spawn(async move { me.reprobe(&ctx).await });
                }
                return p.status.clone();
            }
        }
        self.reprobe(ctx).await
    }

    /// Probes every context in the background (at startup), so the first
    /// `/v1/clusters` answers from the cache.
    pub fn warm(self: &Arc<Self>) {
        for ctx in self.contexts() {
            let me = self.clone();
            tokio::spawn(async move { me.status(&ctx).await });
        }
    }

    async fn reprobe(&self, ctx: &str) -> ClusterStatus {
        let status = self.probe(ctx).await;
        self.probes.lock().unwrap().insert(
            ctx.to_string(),
            Probed {
                at: Instant::now(),
                status: status.clone(),
                refreshing: false,
            },
        );
        status
    }

    /// Version probe with a 5 s ceiling; errors become plain messages
    /// (`message`) with the original text kept apart (`raw`).
    pub async fn probe(&self, ctx: &str) -> ClusterStatus {
        let res = tokio::time::timeout(PROBE_TIMEOUT, async {
            let client = self.client(ctx).await?;
            Ok::<_, anyhow::Error>(client.apiserver_version().await?)
        })
        .await;
        match res {
            Ok(Ok(v)) => ClusterStatus {
                reachable: true,
                version: Some(v.git_version),
                message: None,
                raw: None,
            },
            Ok(Err(e)) => ClusterStatus {
                reachable: false,
                version: None,
                message: Some(classify(e.as_ref()).message().into()),
                raw: Some(format!("{e:#}")),
            },
            Err(_) => ClusterStatus {
                reachable: false,
                version: None,
                message: Some("Cluster unreachable (timed out after 5 s)".into()),
                raw: Some("timeout 5 s".into()),
            },
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Failure {
    /// Bad or missing kubeconfig entry for this context.
    Config,
    /// 401/403 or a failing auth plugin.
    Credentials,
    /// Connect, TLS, DNS, anything else on the wire.
    Unreachable,
}

impl Failure {
    pub fn message(self) -> &'static str {
        match self {
            Failure::Config => "Invalid kubeconfig",
            Failure::Credentials => "Credentials expired or refused",
            Failure::Unreachable => "Cluster unreachable",
        }
    }
}

/// Classify on error types, walking the source chain (never on message text).
pub fn classify(err: &(dyn std::error::Error + 'static)) -> Failure {
    let mut cur: Option<&(dyn std::error::Error + 'static)> = Some(err);
    let mut config = false;
    while let Some(e) = cur {
        if let Some(ke) = e.downcast_ref::<kube::Error>() {
            match ke {
                kube::Error::Api(st) if matches!(st.code, 401 | 403) => {
                    return Failure::Credentials
                }
                kube::Error::Auth(_) => return Failure::Credentials,
                kube::Error::InferKubeconfig(_) | kube::Error::InferConfig(_) => config = true,
                _ => {}
            }
        }
        if e.is::<kube::client::AuthError>() {
            return Failure::Credentials;
        }
        if e.is::<kube::config::KubeconfigError>() || e.is::<kube::config::InferConfigError>() {
            config = true;
        }
        cur = e.source();
    }
    if config {
        Failure::Config
    } else {
        Failure::Unreachable
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    fn kubeconfig(server: &str, ctx: &str) -> Kube {
        Kube::from_kubeconfig_yaml(&format!(
            "apiVersion: v1\nkind: Config\nclusters:\n- name: c\n  cluster: {{server: \"{server}\"}}\n\
             contexts:\n- name: {ctx}\n  context: {{cluster: c, user: u}}\nusers:\n- name: u\n  user: {{token: t}}\n"
        ))
        .unwrap()
    }

    #[test]
    fn classify_by_type_not_text() {
        let mut st = kube::core::Status::failure("denied", "Forbidden");
        st.code = 403;
        let e = kube::Error::Api(Box::new(st));
        assert_eq!(classify(&e), Failure::Credentials);
        let mut st = kube::core::Status::failure("boom", "InternalError");
        st.code = 500;
        assert_eq!(
            classify(&kube::Error::Api(Box::new(st))),
            Failure::Unreachable
        );
        // words like "auth"/"token" in plain text must not matter
        let e = anyhow!("connect to auth-token.example:401 refused");
        assert_eq!(classify(e.as_ref()), Failure::Unreachable);
    }

    #[tokio::test]
    async fn probe_401_is_credentials_with_raw() {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = l.local_addr().unwrap().port();
        tokio::spawn(async move {
            loop {
                let (mut s, _) = l.accept().await.unwrap();
                let mut b = [0u8; 2048];
                let _ = s.read(&mut b).await;
                let body = r#"{"kind":"Status","apiVersion":"v1","status":"Failure","message":"Unauthorized","reason":"Unauthorized","code":401}"#;
                let r = format!(
                    "HTTP/1.1 401 Unauthorized\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = s.write_all(r.as_bytes()).await;
            }
        });
        let k = kubeconfig(&format!("http://127.0.0.1:{port}"), "plain");
        let st = k.probe("plain").await;
        assert!(!st.reachable);
        assert_eq!(
            st.message.as_deref(),
            Some("Credentials expired or refused")
        );
        assert!(st.raw.unwrap().contains("Unauthorized"));
    }

    /// A fake apiserver answering `/version`; every answer after the first
    /// takes `slow`. Counts the requests.
    async fn version_server(slow: Duration) -> (String, Arc<std::sync::atomic::AtomicUsize>) {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = l.local_addr().unwrap().port();
        let hits = Arc::new(AtomicUsize::new(0));
        let h = hits.clone();
        tokio::spawn(async move {
            loop {
                let (mut s, _) = l.accept().await.unwrap();
                let n = h.fetch_add(1, Ordering::SeqCst) + 1;
                tokio::spawn(async move {
                    let mut b = [0u8; 2048];
                    let _ = s.read(&mut b).await;
                    if n > 1 {
                        tokio::time::sleep(slow).await;
                    }
                    let body = r#"{"major":"1","minor":"31","gitVersion":"v1.31.0","gitCommit":"x","gitTreeState":"clean","buildDate":"2026-01-01T00:00:00Z","goVersion":"go1.22","compiler":"gc","platform":"linux/arm64"}"#;
                    let r = format!(
                        "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = s.write_all(r.as_bytes()).await;
                });
            }
        });
        (format!("http://127.0.0.1:{port}"), hits)
    }

    #[tokio::test]
    async fn status_is_cached_then_refreshed_in_the_background() {
        use std::sync::atomic::Ordering;
        let (server, hits) = version_server(Duration::from_secs(1)).await;
        let k = Arc::new(kubeconfig(&server, "a").with_probe_ttl(Duration::from_millis(1500)));
        // no probe yet: probes now
        let first = k.status("a").await;
        assert!(first.reachable, "{first:?}");
        assert_eq!(first.version.as_deref(), Some("v1.31.0"));
        assert_eq!(hits.load(Ordering::SeqCst), 1);
        // fresh: from the cache, no request
        assert_eq!(k.status("a").await, first);
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(hits.load(Ordering::SeqCst), 1);
        // stale: answered at once (the server now takes 1 s), one background probe
        tokio::time::sleep(Duration::from_millis(1500)).await;
        let t = Instant::now();
        assert_eq!(k.status("a").await, first);
        assert_eq!(k.status("a").await, first);
        assert!(
            t.elapsed() < Duration::from_millis(200),
            "{:?}",
            t.elapsed()
        );
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert_eq!(
            hits.load(Ordering::SeqCst),
            2,
            "one background probe, not one per call"
        );
        // once it lands (~1 s), the cache is fresh again: no new probe
        tokio::time::sleep(Duration::from_millis(1100)).await;
        assert_eq!(k.status("a").await, first);
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(hits.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn warm_probes_every_context_ahead_of_the_first_call() {
        use std::sync::atomic::Ordering;
        let (server, hits) = version_server(Duration::ZERO).await;
        let k = Arc::new(kubeconfig(&server, "a"));
        k.warm();
        for _ in 0..50 {
            if hits.load(Ordering::SeqCst) == 1 && k.probes.lock().unwrap().contains_key("a") {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(k.status("a").await.reachable);
        assert_eq!(
            hits.load(Ordering::SeqCst),
            1,
            "the call used the warm cache"
        );
    }

    /// 10.255.255.1 is routed but never answers on most networks: connect
    /// hangs. Needs a network, hence ignored.
    #[tokio::test]
    #[ignore]
    async fn discovery_gives_up_on_a_blackholed_server_after_the_connect_timeout() {
        let k = kubeconfig("https://10.255.255.1:443", "dead");
        let t = Instant::now();
        let r = k.resources("dead", false).await;
        let took = t.elapsed();
        assert!(r.is_err());
        assert!(took < Duration::from_secs(8), "took {took:?}");
    }

    #[tokio::test]
    async fn unknown_context_message_is_plain() {
        let k = kubeconfig("http://127.0.0.1:1", "a");
        let st = k.probe("nope").await;
        assert_eq!(st.message.as_deref(), Some("Cluster unreachable"));
        assert!(st.raw.unwrap().contains("nope"));
    }
}
