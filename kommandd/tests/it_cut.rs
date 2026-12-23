//! Integration: needs a real cluster. `KOMMAND_IT_CONTEXT=<ctx> cargo test --test it_cut -- --ignored`.
//! The network between kommandd and the cluster freezes for 80 s, or changes (its connections go
//! dead, new ones work), without a sleep and without an error, while objects of namespaces
//! `kommand-it-cut-*` (deleted after) change. Never point this at
//! production.

mod local;

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use k8s_openapi::api::core::v1::{ConfigMap, Namespace};
use kommandd::{config::HistorySettings, history::History, kube::Kube, triage::Triage};
use kube::api::{Api, DeleteParams, Patch, PatchParams, PostParams};
use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::watch;

/// Which network it is, and whether it is frozen.
type Net = (u32, bool);

fn now() -> i64 {
    let d = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
    d.as_secs() as i64
}

/// Carries bytes one way. Frozen, it keeps them for later, as a network that sends again does. Of
/// another network than now, it is dead: nothing passes any more, and nothing says so.
async fn carry(
    mut from: tokio::net::tcp::OwnedReadHalf,
    mut to: tokio::net::tcp::OwnedWriteHalf,
    mut net: watch::Receiver<Net>,
    born: u32,
) {
    let (mut held, mut buf) = (Vec::new(), vec![0u8; 64 * 1024]);
    loop {
        let (now, stopped) = *net.borrow_and_update();
        if now != born {
            std::future::pending::<()>().await;
        }
        if !stopped && !held.is_empty() {
            if to.write_all(&held).await.is_err() {
                return;
            }
            held.clear();
        }
        tokio::select! {
            r = from.read(&mut buf) => match r {
                Ok(n) if n > 0 => held.extend_from_slice(&buf[..n]),
                _ => return,
            },
            _ = net.changed() => {}
        }
    }
}

async fn proxy(to: String, net: watch::Receiver<Net>) -> u16 {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = l.local_addr().unwrap().port();
    tokio::spawn(async move {
        while let Ok((client, _)) = l.accept().await {
            let (to, net) = (to.clone(), net.clone());
            let born = net.borrow().0;
            tokio::spawn(async move {
                let Ok(server) = TcpStream::connect(&to).await else {
                    return;
                };
                let ((cr, cw), (sr, sw)) = (client.into_split(), server.into_split());
                tokio::select! {
                    _ = carry(cr, sw, net.clone(), born) => {}
                    _ = carry(sr, cw, net, born) => {}
                }
            });
        }
    });
    port
}

async fn until(what: &str, ok: impl Fn() -> bool) {
    for _ in 0..240 {
        if ok() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    panic!("{what}: not in 2 min");
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs KOMMAND_IT_CONTEXT, takes 2 min"]
async fn a_frozen_network_leaves_a_hole_and_intervals() {
    changes_during("frozen", false, 80).await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs KOMMAND_IT_CONTEXT, takes 1 min"]
async fn another_network_after_20_s_leaves_a_hole_and_intervals() {
    changes_during("switched", true, 20).await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs KOMMAND_IT_CONTEXT, takes 1 min"]
async fn another_network_at_once_leaves_a_hole_and_intervals() {
    changes_during("moved", true, 1).await;
}

/// Frozen for `cut` seconds; `dies`: what was connected before stays dead after.
async fn changes_during(name: &str, dies: bool, cut: u64) {
    let ns_name = format!("kommand-it-cut-{name}");
    let ns_name = ns_name.as_str();
    let cut = Duration::from_secs(cut);
    let ctx = local::context();
    // the same cluster, by a road that can freeze
    let mut cfg = kube::config::Kubeconfig::read().unwrap();
    let cluster = {
        let c = cfg.contexts.iter().find(|c| c.name == ctx).unwrap();
        c.context.as_ref().unwrap().cluster.clone()
    };
    let c = cfg.clusters.iter_mut().find(|c| c.name == cluster);
    let c = c.unwrap().cluster.as_mut().unwrap();
    let url: http::Uri = c.server.as_ref().unwrap().parse().unwrap();
    let (host, port) = (
        url.host().unwrap().to_string(),
        url.port_u16().unwrap_or(443),
    );
    let (freeze, frozen) = watch::channel((0, false));
    let through = proxy(format!("{host}:{port}"), frozen).await;
    c.server = Some(format!("https://127.0.0.1:{through}"));
    c.tls_server_name.get_or_insert(host);

    let direct = Kube::from_kubeconfig().unwrap().client(&ctx).await.unwrap();
    let spaces: Api<Namespace> = Api::all(direct.clone());
    let _ = spaces.delete(ns_name, &DeleteParams::default()).await;
    while spaces.get_opt(ns_name).await.unwrap().is_some() {
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    let ns = serde_json::from_value(json!({"metadata": {"name": ns_name}})).unwrap();
    spaces.create(&PostParams::default(), &ns).await.unwrap();
    let cms: Api<ConfigMap> = Api::namespaced(direct, ns_name);
    for name in ["stays", "goes"] {
        let cm = serde_json::from_value(
            json!({"metadata": {"name": name, "labels": {"x": "1"}}, "data": {"a": "1"}}),
        );
        let made = cms.create(&PostParams::default(), &cm.unwrap()).await;
        made.unwrap();
    }

    let dir = std::env::temp_dir().join(format!("kommand-it-cut-{name}-{}", std::process::id()));
    let h = History::open(&dir, b"it-key", HistorySettings::default()).unwrap();
    h.start();
    let triage = Triage::recorded(Ok(h.clone()));
    let kube = Arc::new(Kube::new(cfg));
    let s = triage.open(&kube, &ctx).await.unwrap();
    until("recording", || s.inner.recording()).await;
    tokio::time::sleep(Duration::from_secs(20)).await; // a tick or two

    freeze.send_replace((u32::from(dies), true));
    let start = tokio::time::Instant::now();
    tokio::time::sleep(cut.min(Duration::from_secs(5))).await;
    if dies && cut < Duration::from_secs(5) {
        freeze.send_replace((1, false));
    }
    let changed = now();
    let label = Patch::Merge(json!({"metadata": {"labels": {"x": null}}}));
    let by = PatchParams::default();
    cms.patch("stays", &by, &label).await.unwrap();
    cms.delete("goes", &DeleteParams::default()).await.unwrap();
    tokio::time::sleep_until(start + cut).await;
    let while_cut = s.inner.recording();
    freeze.send_replace((u32::from(dies), false));
    let rows = || -> Vec<Value> {
        h.flush();
        let l = h.store.between(&ctx, changed - 3, now() + 5).unwrap();
        l.iter()
            .filter(|l| l.ns == ns_name && l.what != "created")
            .map(|l| {
                json!([
                    l.name,
                    l.what,
                    l.at - changed,
                    l.after.map(|a| a - changed),
                    l.actor
                ])
            })
            .collect()
    };
    until("both changes", || rows().len() >= 2).await;
    until("recording again", || s.inner.recording()).await;
    let (rows, ranges) = (rows(), h.store.ranges(&ctx, 0).unwrap());
    let ranges: Vec<_> = ranges
        .iter()
        .map(|r| (r.0 - changed, r.1 - changed))
        .collect();
    let _ = spaces.delete(ns_name, &DeleteParams::default()).await;
    let _ = std::fs::remove_dir_all(&dir);
    println!("{name}: changes at 0: {rows:?}\nranges {ranges:?}\nwhile cut: recording {while_cut}");

    for r in &rows {
        let (at, after) = (r[2].as_i64().unwrap(), r[3].as_i64());
        assert!(at >= 0 && after.is_some_and(|a| a <= 0), "{r}: not then");
        assert_eq!(r[4], Value::Null, "{r}");
    }
    if cut > Duration::from_secs(60) {
        assert!(!while_cut, "said it was recording");
    }
    // seen at the next question (15 s, given up after 5), then listed again, some requests first on a dead
    // connection (about 50 s): not when the dead watches end (5 min)
    let late = rows.iter().filter_map(|r| r[2].as_i64()).max().unwrap();
    assert!(late <= cut.as_secs() as i64 + 90, "found {late} s after");
    assert!(!ranges.iter().any(|r| r.0 <= 0 && 0 <= r.1), "{ranges:?}");
    assert_eq!(ranges.len(), 2, "{ranges:?}");
}

/// A server that takes every request and answers none: how many `/version` wait at once?
#[tokio::test(flavor = "multi_thread")]
#[ignore = "takes 50 s"]
async fn a_server_that_never_answers_is_asked_one_question_at_a_time() {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = l.local_addr().unwrap().port();
    // waiting now, most at once, in all
    let count = Arc::new([const { AtomicUsize::new(0) }; 3]);
    let c = count.clone();
    tokio::spawn(async move {
        while let Ok((mut s, _)) = l.accept().await {
            let c = c.clone();
            tokio::spawn(async move {
                let mut buf = [0u8; 4096];
                let n = s.read(&mut buf).await.unwrap_or(0);
                let asked = buf[..n].starts_with(b"GET /version");
                if asked {
                    let now = c[0].fetch_add(1, Ordering::SeqCst) + 1;
                    c[1].fetch_max(now, Ordering::SeqCst);
                    c[2].fetch_add(1, Ordering::SeqCst);
                }
                while s.read(&mut buf).await.is_ok_and(|n| n > 0) {}
                if asked {
                    c[0].fetch_sub(1, Ordering::SeqCst);
                }
            });
        }
    });
    let kube = Kube::from_kubeconfig_yaml(&format!(
        "apiVersion: v1\nkind: Config\nclusters:\n- name: c\n  cluster: {{server: \"http://127.0.0.1:{port}\"}}\n\
         contexts:\n- name: x\n  context: {{cluster: c, user: u}}\nusers:\n- name: u\n  user: {{token: t}}\n"
    ));
    let dir = std::env::temp_dir().join(format!("kommand-it-mute-{}", std::process::id()));
    let h = History::open(&dir, b"it-key", HistorySettings::default()).unwrap();
    let triage = Triage::recorded(Ok(h));
    let s = triage.open(&Arc::new(kube.unwrap()), "x").await.unwrap();
    tokio::time::sleep(Duration::from_secs(52)).await;
    let [now, most, all] = [0, 1, 2].map(|i| count[i].load(Ordering::SeqCst));
    let _ = std::fs::remove_dir_all(&dir);
    println!("/version: {all} asked, {most} at once, {now} still waiting");
    assert!(!s.inner.recording());
    assert_eq!((now, most, all), (0, 1, 3));
}
