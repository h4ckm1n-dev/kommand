//! The cluster the integration tests may change: one on this machine (kind, k3d, minikube, OrbStack…), whatever its name.

pub fn context() -> String {
    let ctx = std::env::var("KOMMAND_IT_CONTEXT").expect("KOMMAND_IT_CONTEXT");
    let cfg = kube::config::Kubeconfig::read().unwrap();
    assert!(
        is_ours(&cfg, &ctx),
        "integration tests change what they find: only a cluster on this machine, not {ctx}"
    );
    ctx
}

/// ponytail: a tunnel to a far cluster looks local when nothing in the kubeconfig tells; its name is then the only sign.
fn is_ours(cfg: &kube::config::Kubeconfig, ctx: &str) -> bool {
    let named = cfg.contexts.iter().find(|c| c.name == ctx);
    let Some(name) = named.and_then(|c| c.context.as_ref()).map(|c| &c.cluster) else {
        return false;
    };
    let found = cfg.clusters.iter().find(|c| &c.name == name);
    let Some(c) = found.and_then(|c| c.cluster.as_ref()) else {
        return false;
    };
    !kommandd::policy::resolve(ctx, None).prod
        && c.proxy_url.is_none()
        && c.tls_server_name.is_none()
        && c.server.as_deref().is_some_and(is_local)
}

fn is_local(server: &str) -> bool {
    let host = server.parse::<axum::http::Uri>().ok();
    matches!(
        host.as_ref().and_then(|u| u.host()),
        Some("127.0.0.1" | "0.0.0.0" | "localhost" | "[::1]")
    )
}

#[test]
fn only_this_machine_is_local() {
    assert!(is_local("https://127.0.0.1:6443"));
    assert!(is_local("https://localhost:6443/x"));
    for far in [
        "",
        "https://10.0.0.1:6443",
        "https://127.0.0.1.example.com",
        "https://localhost@example.com:6443",
    ] {
        assert!(!is_local(far), "{far}");
    }
}

#[test]
fn a_tunnel_that_shows_is_refused() {
    let ours = |ctx: &str, more: &str| {
        let y = format!("contexts: [{{name: {ctx}, context: {{cluster: c, user: u}}}}]\nclusters: [{{name: c, cluster: {{server: 'https://127.0.0.1:6443'{more}}}}}]");
        is_ours(&kube::config::Kubeconfig::from_yaml(&y).unwrap(), ctx)
    };
    assert!(ours("kind-kind", ""));
    assert!(!ours("shop-prod", ""));
    assert!(!ours("dev", ", tls-server-name: api.example.com"));
    assert!(!ours("dev", ", proxy-url: 'http://10.0.0.1:3128'"));
}
