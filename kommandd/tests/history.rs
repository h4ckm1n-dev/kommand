//! The recorder on made-up objects, no cluster: what reaches the file, what it can tell back,
//! and how much it writes for a big cluster.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use k8s_openapi::api::core::v1::Pod;
use kommandd::config::HistorySettings;
use kommandd::history::{History, Recorder};
use serde_json::{json, Value};

const DAY: i64 = 86400;

/// A throwaway folder, removed when the test ends.
struct Dir(PathBuf);
impl Dir {
    fn new(name: &str) -> Dir {
        let d = std::env::temp_dir().join(format!("kommand-it-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        Dir(d)
    }
}
impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn open(d: &Dir, settings: HistorySettings) -> (Arc<History>, Recorder) {
    let h = History::open(&d.0, b"the key, kept elsewhere", settings).unwrap();
    let r = h.recorder("ctx").unwrap();
    (h, r)
}

fn now() -> i64 {
    k8s_openapi::jiff::Timestamp::now().as_second()
}
fn rfc(t: i64) -> String {
    k8s_openapi::jiff::Timestamp::from_second(t)
        .unwrap()
        .to_string()
}

fn object(kind: &str, name: &str, body: Value, created: i64) -> Value {
    let mut o = json!({"apiVersion": "v1", "kind": kind, "metadata": {"name": name, "namespace": "shop",
        "uid": format!("{kind}-{name}"), "creationTimestamp": rfc(created), "resourceVersion": "1"}});
    o.as_object_mut()
        .unwrap()
        .extend(body.as_object().unwrap().clone());
    o
}
fn deploy(replicas: i64, image: &str, who: &str, at: i64) -> Value {
    let mut o = object(
        "Deployment",
        "web",
        json!({"spec": {"replicas": replicas,
        "template": {"spec": {"containers": [{"name": "web", "image": image}]}}}}),
        now() - 60 * DAY,
    );
    o["metadata"]["managedFields"] =
        json!([{"manager": who, "operation": "Update", "time": rfc(at), "fieldsV1": {}}]);
    o
}

fn all_bytes(dir: &Path) -> Vec<u8> {
    let mut out = Vec::new();
    for e in std::fs::read_dir(dir).unwrap() {
        out.extend(std::fs::read(e.unwrap().path()).unwrap_or_default());
    }
    out
}
fn holds(bytes: &[u8], what: &str) -> bool {
    bytes.windows(what.len()).any(|w| w == what.as_bytes())
}
fn hex(b: &[u8]) -> String {
    b.iter().map(|b| format!("{b:02x}")).collect()
}

#[test]
fn no_secret_value_reaches_the_file_in_any_form() {
    let d = Dir::new("secret");
    let (h, r) = open(&d, HistorySettings::default());
    let t = now();
    // (clear, base64)
    let values = [
        ("hunter2-first", "aHVudGVyMi1maXJzdA=="),
        ("hunter2-second", "aHVudGVyMi1zZWNvbmQ="),
        ("0417", "MDQxNw=="),
    ];
    let secret = |key: &str, v: &str, clear: &str| {
        let mut o = object(
            "Secret",
            "db",
            json!({"type": "Opaque", "data": {key: v, "pin": "MDQxNw=="}}),
            t - 3600,
        );
        o["metadata"]["annotations"] = json!({
            "kubectl.kubernetes.io/last-applied-configuration": format!("{{\"stringData\":{{\"{key}\":\"{clear}\"}}}}"),
            "team/note": format!("password {clear}, pin 0417"), "team/copy": v});
        o["metadata"]["labels"] = json!({"app": "web", "pw": clear});
        o
    };
    r.observe("Secret", &secret("url", values[0].1, values[0].0), true, t);
    r.observe(
        "Secret",
        &secret("url", values[1].1, values[1].0),
        false,
        t + 1,
    );
    r.observe(
        "Secret",
        &secret("dsn", values[1].1, values[1].0),
        false,
        t + 2,
    );
    r.deleted("Secret-db", t + 3);
    // Helm keeps a chart's values in its own Secret, or ConfigMap
    for kind in ["Secret", "ConfigMap"] {
        let mut o = object(
            kind,
            "sh.helm.release.v1.web.v1",
            json!({"data": {"release": values[0].1}}),
            t,
        );
        o["metadata"]["labels"] = json!({"owner": "helm"});
        r.observe(kind, &o, true, t);
    }
    // a workload that quotes it, its plain checksum, an event about it
    let sum = hex(ring::digest::digest(&ring::digest::SHA256, b"0417").as_ref());
    let web = object(
        "Deployment",
        "web",
        json!({"spec": {"template": {
        "metadata": {"annotations": {"checksum/secret": sum}},
        "spec": {"containers": [{"name": "web", "env": [{"name": "DB_PASSWORD", "value": values[0].0}]}]}}}}),
        t,
    );
    r.observe("Deployment", &web, true, t);
    r.event(
        &json!({"metadata": {"uid": "e1"}, "reason": "Failed", "count": 1, "lastTimestamp": rfc(t),
        "message": format!("cannot connect to pg://u:{}@db", values[0].0),
        "involvedObject": {"kind": "Pod", "namespace": "shop", "name": "x"}}),
        None,
        t,
    );

    for step in ["written", "closed"] {
        h.flush();
        let bytes = all_bytes(&d.0);
        assert!(
            holds(&bytes, "team/note") && holds(&bytes, "url"),
            "the names are there"
        );
        for (clear, b64) in values {
            assert!(
                !holds(&bytes, b64) && !holds(&bytes, b64.trim_end_matches('=')),
                "{step}: {b64}"
            );
            // "0417" alone may be part of a time or a mark: looked for as it would be written
            let forms = if clear.len() > 4 {
                vec![clear.to_string()]
            } else {
                vec![format!("\"{clear}\""), format!("pin {clear}")]
            };
            for f in forms {
                assert!(!holds(&bytes, &f), "{step}: {f}");
            }
            for s in [clear, b64] {
                let plain = hex(ring::digest::digest(&ring::digest::SHA256, s.as_bytes()).as_ref());
                assert!(
                    !holds(&bytes, &plain[..16]),
                    "{step}: a hash anyone can compute"
                );
            }
        }
        assert!(!holds(&bytes, "the key, kept elsewhere"));
    }
    let all = h.store.between("ctx", 0, t + 10).unwrap();
    let told: Vec<String> = all
        .iter()
        .filter(|l| l.kind == "Secret")
        .map(|l| h.store.full("ctx", l.id).unwrap().unwrap().0.summary)
        .collect();
    assert_eq!(told.len(), 4, "{told:?}");
    assert_eq!(told[0], "Deleted");
    assert!(told[1].contains("key url renamed to dsn"), "{told:?}");
    assert!(told[2].contains("key changed: url"), "{told:?}");
}

#[test]
fn the_file_is_only_ours_and_so_are_its_companions() {
    use std::os::unix::fs::PermissionsExt;
    let d = Dir::new("mode");
    let (h, r) = open(&d, HistorySettings::default());
    r.observe(
        "ConfigMap",
        &object("ConfigMap", "c", json!({"data": {"a": "1"}}), now()),
        true,
        now(),
    );
    h.flush();
    let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(&d.0), 0o700);
    let files: Vec<_> = std::fs::read_dir(&d.0)
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    assert!(files.len() >= 2, "{files:?}");
    for f in files {
        assert_eq!(mode(&f), 0o600, "{}", f.display());
    }
}

#[test]
fn changes_are_dated_named_and_can_be_undone_one_by_one() {
    let d = Dir::new("undo");
    let (h, r) = open(&d, HistorySettings::default());
    let t = now() - 1000;
    r.observe(
        "Deployment",
        &deploy(2, "x/web:1", "argocd-controller", t - DAY),
        true,
        t,
    );
    r.tick(true, t);
    r.observe(
        "Deployment",
        &deploy(5, "x/web:1", "kubectl-edit", t + 10),
        false,
        t + 10,
    );
    let mut beat = deploy(5, "x/web:1", "kubectl-edit", t + 10);
    beat["status"] = json!({"readyReplicas": 3});
    beat["metadata"]["resourceVersion"] = json!("99");
    r.observe("Deployment", &beat, false, t + 20);
    r.observe(
        "Deployment",
        &deploy(5, "x/web:2", "argocd-controller", t + 30),
        false,
        t + 30,
    );
    h.flush();
    let l = h.store.between("ctx", t - 10, t + 100).unwrap();
    let who: Vec<_> = l
        .iter()
        .map(|l| (l.at, l.actor.as_deref().unwrap()))
        .collect();
    assert_eq!(
        who,
        [(t + 30, "argocd-controller"), (t + 10, "kubectl-edit")],
        "a status update is no change"
    );
    let uid = "Deployment-web";
    let (before, after) = h.store.around("ctx", uid, l[1].id).unwrap();
    let get = |v: &Option<Value>, p: &str| v.as_ref().unwrap().pointer(p).unwrap().clone();
    assert_eq!(
        (
            get(&before, "/spec/replicas"),
            get(&after, "/spec/replicas")
        ),
        (json!(2), json!(5))
    );
    let image = "/spec/template/spec/containers/0/image";
    assert_eq!(
        get(&h.store.state_at("ctx", uid, t + 29).unwrap(), image),
        "x/web:1"
    );
    assert_eq!(
        get(&h.store.state_at("ctx", uid, t + 30).unwrap(), image),
        "x/web:2"
    );
}

#[test]
fn what_changed_while_nobody_recorded_is_found_and_its_time_not_invented() {
    let d = Dir::new("gap");
    let t = now() - 10_000;
    let cm = |v: &str| object("ConfigMap", "c", json!({"data": {"a": v}}), t - 40 * DAY);
    {
        let (h, r) = open(&d, HistorySettings::default());
        r.observe(
            "Deployment",
            &deploy(2, "x:1", "argocd-controller", t - DAY),
            true,
            t,
        );
        r.observe("ConfigMap", &cm("1"), true, t);
        r.observe(
            "ConfigMap",
            &object("ConfigMap", "gone", json!({}), t - 40 * DAY),
            true,
            t,
        );
        for s in (0..=600).step_by(30) {
            r.tick(true, t + s);
        }
        drop(r);
        h.flush();
    }
    let (h, r) = open(&d, HistorySettings::default());
    let back = t + 5000;
    // changed by someone at a time the cluster tells; and with no trace of who or when
    r.observe(
        "Deployment",
        &deploy(3, "x:1", "kubectl-scale", t + 3000),
        true,
        back,
    );
    r.observe("ConfigMap", &cm("2"), true, back);
    r.listed("ConfigMap", |uid| uid == "ConfigMap-c", back);
    r.tick(true, back);
    r.tick(true, back + 30);
    r.tick(true, back + 500); // asleep in between: listed again before the time counts
    r.listed("ConfigMap", |uid| uid == "ConfigMap-c", back + 510);
    r.tick(true, back + 511);
    drop(r);
    h.flush();
    let l = h.store.between("ctx", t, back + 1000).unwrap();
    let got: Vec<_> = l
        .iter()
        .map(|l| (l.name.as_str(), l.what.as_str(), l.at, l.after))
        .collect();
    assert_eq!(
        got,
        [
            ("gone", "deleted", back, Some(t + 600)),
            ("c", "changed", back, Some(t + 600)),
            ("web", "changed", t + 3000, None)
        ]
    );
    assert_eq!(
        h.store.ranges("ctx", 0).unwrap(),
        [(t, t + 600), (back, back + 30), (back + 511, back + 511)]
    );
}

/// An object of one ConfigMap key per name, with these managedFields entries (manager, time).
fn labelled(labels: Value, by: &[(&str, i64)]) -> Value {
    let mut o = object(
        "ConfigMap",
        "c",
        json!({"data": {"a": "1"}}),
        now() - 60 * DAY,
    );
    o["metadata"]["labels"] = labels;
    let m: Vec<Value> = by
        .iter()
        .map(|(m, t)| json!({"manager": m, "operation": "Update", "time": rfc(*t), "fieldsV1": {}}))
        .collect();
    o["metadata"]["managedFields"] = json!(m);
    o
}

type Row = (String, i64, Option<i64>, Option<String>);
fn rows(h: &History) -> Vec<Row> {
    h.flush();
    let l = h.store.between("ctx", 0, now() + 10 * DAY).unwrap();
    l.into_iter()
        .rev()
        .map(|l| (l.what, l.at, l.after, l.actor))
        .collect()
}

#[test]
fn a_removal_is_not_blamed_on_whoever_wrote_before() {
    let d = Dir::new("removal");
    let (h, r) = open(&d, HistorySettings::default());
    let t = now() - 1000;
    let maker = ("kubectl-create", t - 77);
    r.observe(
        "ConfigMap",
        &labelled(json!({"x": "1", "y": "1"}), &[maker]),
        true,
        t,
    );
    r.tick(true, t);
    // nobody's entry moves when a field is removed
    r.observe(
        "ConfigMap",
        &labelled(json!({"y": "1"}), &[maker]),
        false,
        t + 5,
    );
    // an entry that moves for something not recorded, then a removal
    let status = ("kommandd", t + 6);
    r.observe(
        "ConfigMap",
        &labelled(json!({"y": "1"}), &[maker, status]),
        false,
        t + 6,
    );
    r.observe(
        "ConfigMap",
        &labelled(json!({}), &[maker, status]),
        false,
        t + 7,
    );
    // a change whose author is known
    let edit = ("kubectl-edit", t + 9);
    r.observe(
        "ConfigMap",
        &labelled(json!({"z": "1"}), &[maker, status, edit]),
        false,
        t + 9,
    );
    // found later in one go: someone wrote, and something is gone: maybe not by the same
    let late = ("kubectl-label", t + 20);
    r.observe(
        "ConfigMap",
        &labelled(json!({"w": "1"}), &[maker, status, edit, late]),
        true,
        t + 30,
    );
    let c = |at: i64, who: Option<&str>| ("changed".to_string(), at, None, who.map(String::from));
    assert_eq!(
        rows(&h),
        [
            c(t + 5, None),
            c(t + 7, None),
            c(t + 9, Some("kubectl-edit")),
            c(t + 30, None)
        ]
    );
}

#[test]
fn what_happened_while_the_mac_slept_is_not_dated_at_its_waking() {
    let d = Dir::new("sleep");
    let (h, r) = open(&d, HistorySettings::default());
    let t = now() - 20_000;
    let by = [("kubectl-create", t - 77)];
    r.observe("ConfigMap", &labelled(json!({"x": "1"}), &by), true, t);
    r.observe(
        "ConfigMap",
        &object("ConfigMap", "gone", json!({}), t - 60 * DAY),
        true,
        t,
    );
    r.listed("ConfigMap", |_| true, t);
    r.tick(true, t);
    r.tick(true, t + 15);
    let mut again = r.relists();
    again.borrow_and_update();
    // the watch wakes before the clock ticks, and tells old news as if it were new
    let woke = t + 9000;
    r.deleted("ConfigMap-gone", woke);
    r.observe("ConfigMap", &labelled(json!({}), &by), false, woke);
    assert_eq!(
        rows(&h),
        [
            ("deleted".to_string(), woke, Some(t + 15), None),
            ("changed".to_string(), woke, Some(t + 15), None)
        ]
    );
    // the first tick asks for full lists, and claims nothing before them
    assert!(!r.tick(true, woke + 1));
    assert!(again.has_changed().unwrap());
    assert!(!r.tick(true, woke + 16));
    r.listed("ConfigMap", |uid| uid == "ConfigMap-c", woke + 17);
    assert!(r.tick(true, woke + 18));
    // seen live again
    r.deleted("ConfigMap-c", woke + 20);
    assert_eq!(rows(&h)[2], ("deleted".to_string(), woke + 20, None, None));
    assert_eq!(
        h.store.ranges("ctx", 0).unwrap(),
        [(t, t + 15), (woke + 18, woke + 18)]
    );
}

#[test]
fn a_failed_write_loses_nothing_and_its_time_is_not_claimed() {
    let d = Dir::new("failed");
    let (h, r) = open(&d, HistorySettings::default());
    let t = now();
    let cm = |v: &str| object("ConfigMap", "c", json!({"data": {"a": v}}), t - 60 * DAY);
    r.observe("ConfigMap", &cm("1"), true, t - 30);
    r.listed("ConfigMap", |_| true, t - 30);
    assert!(r.tick(true, t - 30));
    assert!(r.tick(true, t - 5));
    h.flush();
    let mut again = r.relists();
    again.borrow_and_update();
    // another program holds the file: the write gives up
    let other = rusqlite::Connection::open(&h.store.path).unwrap();
    other.execute_batch("BEGIN IMMEDIATE").unwrap();
    r.observe("ConfigMap", &cm("2"), false, t);
    other.execute_batch("ROLLBACK").unwrap();
    assert!(!r.tick(true, t + 10), "not recorded any more");
    assert!(!again.has_changed().unwrap(), "not before it is worth it");
    assert!(!r.tick(true, t + 100), "writing works: listed again first");
    assert!(again.has_changed().unwrap());
    r.observe("ConfigMap", &cm("2"), true, t + 101);
    r.listed("ConfigMap", |_| true, t + 101);
    assert!(r.tick(true, t + 102));
    let got = rows(&h);
    assert_eq!(got.len(), 1, "{got:?}");
    assert_eq!(
        (got[0].0.as_str(), got[0].1, &got[0].3),
        ("changed", t + 101, &None)
    );
    assert!(got[0].2.is_some_and(|a| a < t), "{got:?}");
    let ranges = h.store.ranges("ctx", 0).unwrap();
    assert_eq!(ranges.len(), 2);
    assert!(
        ranges[0].1 <= t - 5 && ranges[1] == (t + 102, t + 102),
        "{ranges:?}"
    );
}

#[test]
fn a_context_name_given_to_another_cluster_starts_a_history_of_its_own() {
    let d = Dir::new("cluster");
    let t = now();
    let (h, r) = open(&d, HistorySettings::default());
    r.claim("cluster-a");
    r.observe(
        "ConfigMap",
        &object("ConfigMap", "a", json!({}), t - 100),
        true,
        t,
    );
    r.tick(true, t);
    drop(r);
    let r = h.recorder("ctx").unwrap();
    r.claim("cluster-b");
    r.listed("ConfigMap", |_| false, t + 5);
    r.observe(
        "ConfigMap",
        &object("ConfigMap", "b", json!({}), t - 50),
        true,
        t + 5,
    );
    let names = || {
        h.flush();
        let l = h.store.between("ctx", 0, t + 100).unwrap();
        l.into_iter()
            .map(|l| format!("{} {}", l.name, l.what))
            .collect::<Vec<_>>()
    };
    assert_eq!(
        names(),
        ["b created"],
        "cluster-a's objects were not deleted"
    );
    drop(r);
    h.recorder("ctx").unwrap().claim("cluster-a");
    assert_eq!(names(), ["a created"], "the name came back");
}

#[test]
fn a_context_name_is_told_by_its_address_when_kube_system_is_refused() {
    let d = Dir::new("address");
    let t = now();
    let (h, r) = open(&d, HistorySettings::default());
    drop(r);
    let visit = |address: &str, uid: &str, name: &str, at: i64| {
        let r = h.recorder("ctx").unwrap().at(address);
        r.claim(uid);
        let o = object("ConfigMap", name, json!({}), t - 100);
        r.observe("ConfigMap", &o, true, at);
        r.listed("ConfigMap", |uid| uid == format!("ConfigMap-{name}"), at);
        drop(r);
        h.flush();
        let l = h.store.between("ctx", 0, t + 100).unwrap();
        let mut said: Vec<_> = l
            .into_iter()
            .map(|l| format!("{} {}", l.name, l.what))
            .collect();
        said.sort();
        said.join(", ")
    };
    assert_eq!(visit("https://a CA-1", "", "a", t), "a created");
    assert_eq!(
        visit("https://a CA-2", "", "b", t + 1),
        "b created",
        "another authority"
    );
    assert_eq!(visit("https://a CA-1", "", "a", t + 2), "a created", "back");
    // the uid, once readable, is learnt; then it wins over the address
    assert_eq!(visit("https://a CA-1", "uid-1", "a", t + 3), "a created");
    assert_eq!(visit("https://new CA-1", "uid-1", "a", t + 4), "a created");
    assert_eq!(visit("https://new CA-1", "", "a", t + 5), "a created");
    assert_eq!(visit("https://new CA-1", "uid-2", "c", t + 6), "c created");
}

#[test]
fn a_network_that_goes_silent_is_not_a_quiet_cluster() {
    let d = Dir::new("cut");
    let (h, r) = open(&d, HistorySettings::default());
    let t = now() - 20_000;
    let by = [("kubectl-create", t - 77)];
    let cm = |x: &str| labelled(json!({ "x": x }), &by);
    r.observe("ConfigMap", &cm("1"), true, t);
    r.listed("ConfigMap", |_| true, t);
    r.tick(true, t);
    let tick = |yes: bool, at: i64| {
        r.answered(yes);
        r.tick(true, at)
    };
    assert!(tick(true, t + 15));
    let mut again = r.relists();
    again.borrow_and_update();
    // a short one: the watches may be dead, so all is listed again before the time counts, and
    // what comes until then has no certain time
    assert!(tick(false, t + 35));
    r.observe("ConfigMap", &cm("2"), false, t + 40);
    assert!(!again.has_changed().unwrap());
    assert!(!tick(true, t + 50));
    assert!(again.has_changed().unwrap());
    again.borrow_and_update();
    r.observe("ConfigMap", &cm("3"), true, t + 52);
    assert!(!tick(true, t + 65), "not listed yet");
    r.listed("ConfigMap", |_| true, t + 66);
    assert!(tick(true, t + 67));
    r.observe("ConfigMap", &cm("4"), false, t + 70);
    // a long one: the range stops where it was last sure, and nothing is asked of a dead network
    assert!(tick(false, t + 85));
    assert!(tick(false, t + 100));
    assert!(!tick(false, t + 130));
    assert!(!again.has_changed().unwrap());
    r.observe("ConfigMap", &cm("5"), false, t + 200);
    assert!(!tick(true, t + 201));
    assert!(again.has_changed().unwrap(), "listed again once it answers");
    r.listed("ConfigMap", |_| true, t + 202);
    assert!(tick(true, t + 203));
    let c =
        |at: i64, after: Option<i64>| ("changed".to_string(), t + at, after.map(|a| t + a), None);
    assert_eq!(
        rows(&h),
        [
            c(40, Some(15)),
            c(52, Some(40)),
            c(70, None),
            c(200, Some(70))
        ]
    );
    let ranges = h.store.ranges("ctx", 0).unwrap();
    assert_eq!(ranges, [(t, t + 15), (t + 67, t + 67), (t + 203, t + 203)]);
}

#[test]
fn a_kind_refused_for_a_while_gives_intervals() {
    let d = Dir::new("refused");
    let (h, r) = open(&d, HistorySettings::default());
    let t = now() - 20_000;
    let by = [("kubectl-create", t - 77)];
    let gone = object("ConfigMap", "gone", json!({}), t - 60 * DAY);
    r.observe("ConfigMap", &labelled(json!({"x": "1"}), &by), true, t);
    r.observe("ConfigMap", &gone, true, t);
    r.listed("ConfigMap", |_| true, t);
    r.tick(true, t);
    r.tick(true, t + 15);
    // refused, then refused again: the rest goes on being recorded
    r.lost("ConfigMap");
    assert!(r.tick(true, t + 30));
    r.lost("ConfigMap");
    assert!(r.tick(true, t + 45));
    r.observe("ConfigMap", &labelled(json!({}), &by), true, t + 50);
    r.listed("ConfigMap", |uid| uid != "ConfigMap-gone", t + 50);
    r.observe(
        "ConfigMap",
        &labelled(json!({"y": "1"}), &by),
        false,
        t + 55,
    );
    let c = |what: &str, at, after| (what.to_string(), at, after, None);
    assert_eq!(
        rows(&h),
        [
            c("changed", t + 50, Some(t + 15)),
            c("deleted", t + 50, Some(t + 15)),
            c("changed", t + 55, None)
        ]
    );
}

#[test]
fn a_network_that_comes_and_goes_is_not_asked_for_everything_each_time() {
    let d = Dir::new("flaps");
    let (_h, r) = open(&d, HistorySettings::default());
    let t = now() - 20_000;
    r.listed("ConfigMap", |_| true, t);
    r.tick(true, t);
    let mut again = r.relists();
    again.borrow_and_update();
    let mut asked = Vec::new();
    for i in 1..=80 {
        r.answered(i % 2 == 0);
        r.tick(true, t + i * 15);
        if again.has_changed().unwrap() {
            again.borrow_and_update();
            asked.push(i * 15);
            r.listed("ConfigMap", |_| true, t + i * 15);
        }
    }
    assert_eq!(asked, [30, 60, 90, 150, 270, 510, 810, 1110]);
    // it holds: recorded again, and the next cut is dealt with at once
    r.answered(true);
    assert!(!r.tick(true, t + 1215), "still waits");
    r.answered(true);
    assert!(!r.tick(true, t + 1410));
    r.listed("ConfigMap", |_| true, t + 1411);
    assert!(r.tick(true, t + 1412));
}

#[test]
fn a_range_ends_before_a_write_that_failed() {
    let d = Dir::new("range");
    let (h, r) = open(&d, HistorySettings::default());
    let t = now();
    let cm = |v: &str| object("ConfigMap", "c", json!({"data": {"a": v}}), t - 60 * DAY);
    r.observe("ConfigMap", &cm("1"), true, t - 55);
    r.listed("ConfigMap", |_| true, t - 55);
    assert!(r.tick(true, t - 55) && r.tick(true, t - 5));
    h.flush();
    let other = rusqlite::Connection::open(&h.store.path).unwrap();
    other.execute_batch("BEGIN IMMEDIATE").unwrap();
    r.observe("ConfigMap", &cm("2"), false, t);
    other.execute_batch("ROLLBACK").unwrap();
    // its end is due to be written, and the last sure time is too recent for a sleep
    assert!(!r.tick(true, t + 10));
    assert!(!r.recording());
    h.flush();
    let ranges = h.store.ranges("ctx", 0).unwrap();
    assert!(ranges.len() == 1 && ranges[0].1 < t, "{ranges:?} {t}");
}

#[test]
fn contexts_no_longer_used_are_forgotten() {
    let d = Dir::new("unused");
    let t = now();
    let (h, r) = open(&d, HistorySettings::default());
    r.observe(
        "ConfigMap",
        &object("ConfigMap", "a", json!({}), t - 100),
        true,
        t,
    );
    r.tick(true, t);
    h.clean_up(t + 10 * DAY).unwrap();
    assert!(h.store.known("ctx", "ConfigMap-a").unwrap().is_some());
    h.clean_up(t + 15 * DAY).unwrap();
    assert!(h.store.known("ctx", "ConfigMap-a").unwrap().is_none());
    assert!(h.store.ranges("ctx", 0).unwrap().is_empty());
}

#[test]
fn the_first_look_is_not_said_to_be_the_creation_and_a_status_writer_is_no_author() {
    let d = Dir::new("first");
    let (h, r) = open(&d, HistorySettings::default());
    let t = now();
    let make = |name: &str, by: Value| {
        let mut o = object("ConfigMap", name, json!({}), t - 500);
        o["metadata"]["managedFields"] = by;
        o
    };
    let e = |m: &str, at: i64, sub: &str| json!({"manager": m, "time": rfc(at), "subresource": sub, "fieldsV1": {}});
    r.observe(
        "ConfigMap",
        &make(
            "a",
            json!([e("kubelet", t - 500, "status"), e("helm", t - 500, "")]),
        ),
        true,
        t,
    );
    r.observe(
        "ConfigMap",
        &make(
            "b",
            json!([
                e("kubelet", t - 500, "status"),
                e("kubectl-edit", t - 100, "")
            ]),
        ),
        true,
        t,
    );
    h.flush();
    let l = h.store.between("ctx", 0, t).unwrap();
    let said: Vec<_> = l
        .iter()
        .map(|l| {
            (
                l.name.as_str(),
                l.actor.as_deref(),
                h.store.full("ctx", l.id).unwrap().unwrap().0.summary,
            )
        })
        .collect();
    let first = "Created (shown as first seen)".to_string();
    assert_eq!(
        said,
        [("b", None, first.clone()), ("a", Some("helm"), first)]
    );
}

#[test]
fn marks_once_written_in_french_are_rewritten_once() {
    let d = Dir::new("marks");
    let open = || drop(History::open(&d.0, b"k", HistorySettings::default()).unwrap());
    open();
    let c = rusqlite::Connection::open(d.0.join("history.db")).unwrap();
    let state = || c.query_row("SELECT state FROM objects", [], |r| r.get::<_, String>(0));
    c.execute_batch(
        "DELETE FROM meta WHERE name = 'mark';
         INSERT INTO objects(ctx, uid, kind, ns, name, app, since, at, writers, state)
         VALUES ('x', 'u', 'Secret', 'n', 's', '', 1, 1, '', '{\"a\":\"<masqué 12>\"}');",
    )
    .unwrap();
    open();
    assert_eq!(state().unwrap(), r#"{"a":"<masked 12>"}"#);
    c.execute("UPDATE objects SET state = '<masqué 1>'", [])
        .unwrap();
    open();
    assert_eq!(state().unwrap(), "<masqué 1>", "not at each start");
}

#[test]
fn a_file_we_cannot_trust_is_named_and_left_alone() {
    let d = Dir::new("trust");
    let get = |key: &[u8]| History::open(&d.0, key, HistorySettings::default());
    drop(get(b"k").unwrap());
    let path = d.0.join("history.db");
    let refused = |key: &[u8], what: &str| {
        let e = format!("{:#}", get(key).err().expect("refused"));
        assert!(
            e.contains(what) && e.contains(path.to_str().unwrap()),
            "{e}"
        );
    };
    refused(b"another", "Keychain");
    assert!(get(b"k").is_ok());
    let c = rusqlite::Connection::open(&path).unwrap();
    c.execute_batch("PRAGMA user_version = 99").unwrap();
    drop(c);
    refused(b"k", "another version");
    std::fs::write(
        &path,
        "not a database, but long enough to be looked at".repeat(50),
    )
    .unwrap();
    refused(b"k", "damaged");
}

#[test]
fn an_object_that_never_rests_is_written_now_and_then_with_its_net_change() {
    let d = Dir::new("busy");
    let (h, r) = open(&d, HistorySettings::default());
    let t = now() - 7200;
    for i in 0..720 {
        r.observe(
            "ConfigMap",
            &object(
                "ConfigMap",
                "c",
                json!({"data": {"n": i.to_string()}}),
                t - 40 * DAY,
            ),
            i == 0,
            t + i * 5,
        );
        r.tick(true, t + i * 5);
    }
    r.tick(true, t + 4000);
    h.flush();
    let l = h.store.between("ctx", t, t + 7200).unwrap();
    assert!(
        (12..=30).contains(&l.len()),
        "{} rows for 720 changes",
        l.len()
    );
    let last = h
        .store
        .state_at("ctx", "ConfigMap-c", t + 7200)
        .unwrap()
        .unwrap();
    assert_eq!(last["data"]["n"], "719", "the last value is not lost");
}

#[test]
fn retention_forgets_old_changes_and_stops_claiming_their_time() {
    let d = Dir::new("purge");
    let (h, r) = open(&d, HistorySettings::default());
    let t = now();
    for (i, at) in [t - 20 * DAY, t - 10 * DAY, t].into_iter().enumerate() {
        r.observe("Deployment", &deploy(i as i64, "x:1", "k", at), i == 0, at);
        r.tick(true, at);
        r.tick(true, at + 60);
    }
    h.store.purge(t - 14 * DAY).unwrap();
    let l = h.store.between("ctx", 0, t + 1).unwrap();
    assert_eq!(l.len(), 2);
    assert_eq!(h.store.ranges("ctx", 0).unwrap().len(), 2);
    let s = h
        .store
        .state_at("ctx", "Deployment-web", t - 11 * DAY)
        .unwrap()
        .unwrap();
    assert_eq!(s["spec"]["replicas"], 0, "still rewound past what remains");
}

/// Megabytes this process holds.
fn rss() -> f64 {
    let pid = std::process::id().to_string();
    let out = std::process::Command::new("ps")
        .args(["-o", "rss=", "-p", &pid])
        .output()
        .unwrap();
    String::from_utf8_lossy(&out.stdout)
        .trim()
        .parse::<f64>()
        .unwrap_or(0.0)
        / 1024.0
}

/// One bad day on 5,000 pods: a first read, the status updates, 200 pods in a crash loop, an event
/// for each pod, 2,000 deployments. `--nocapture` prints the figures.
#[test]
fn a_day_of_5000_pods_stays_small() {
    let d = Dir::new("load");
    let (h, r) = open(
        &d,
        HistorySettings {
            max_mb: 64,
            ..Default::default()
        },
    );
    let t = now() - DAY;
    let (start, before) = (std::time::Instant::now(), rss());
    let pod = |i: usize, restarts: i64, at: i64| -> Pod {
        serde_json::from_value(json!({"metadata": {"name": format!("web-{i}"), "namespace": format!("n{}", i % 50), "uid": format!("p{i}"),
            "labels": {"app": "web", "pod-template-hash": "abc"}, "ownerReferences": [{"apiVersion": "apps/v1", "kind": "ReplicaSet", "name": format!("web{}-abc", i % 500), "uid": "r", "controller": true}]},
            "status": {"containerStatuses": [{"name": "app", "image": "x", "imageID": "", "ready": true, "restartCount": restarts,
                "lastState": {"terminated": {"exitCode": 1, "finishedAt": rfc(at)}}}]}})).unwrap()
    };
    for i in 0..5000 {
        r.restarts(&pod(i, 0, t), t);
    }
    let text = "key: value\n".repeat(400);
    for i in 0..1000 {
        r.observe(
            "ConfigMap",
            &object(
                "ConfigMap",
                &format!("c{i}"),
                json!({"data": {"f": text}}),
                t - 40 * DAY,
            ),
            true,
            t,
        );
        r.observe(
            "Secret",
            &object(
                "Secret",
                &format!("s{i}"),
                json!({"data": {"a": "YWJj", "b": "ZGVm"}}),
                t - 40 * DAY,
            ),
            true,
            t,
        );
    }
    let dep = |i: i64, img: i64| {
        let mut o = deploy(2, &format!("x:{img}"), "argocd-controller", t);
        o["metadata"]["name"] = json!(format!("web{i}"));
        o["metadata"]["uid"] = json!(format!("d{i}"));
        o
    };
    for i in 0..500 {
        r.observe("Deployment", &dep(i, 0), true, t);
    }
    h.flush();
    let first = h.store.size().unwrap();
    for hour in 0..24 {
        let at = t + hour * 3600;
        for i in 0..5000 {
            r.restarts(&pod(i, 0, at), at);
        }
        for k in 0..12 {
            for i in 0..200 {
                r.restarts(&pod(i, 1 + hour * 12 + k, at + k * 300), at + k * 300);
            }
        }
        for i in 0..2000 {
            r.observe(
                "Deployment",
                &dep(i % 500, 1 + hour * 4 + i / 500),
                false,
                at + i,
            );
        }
        if hour % 6 == 0 {
            for i in 0..5000 {
                r.event(&json!({"metadata": {"uid": format!("e{hour}-{i}")}, "reason": "FailedScheduling", "count": 3, "lastTimestamp": rfc(at),
                    "message": "0/3 nodes are available: insufficient memory", "involvedObject": {"kind": "Pod", "namespace": "n", "name": format!("web-{i}")}}), None, at);
            }
        }
        r.tick(true, at + 3599);
        h.flush();
    }
    let (size, took) = (h.store.size().unwrap(), start.elapsed());
    let reading = std::time::Instant::now();
    let rows = h.store.between("ctx", t, t + DAY).unwrap().len();
    let read = reading.elapsed();
    println!("first read {} KB, after a day {} MB in {rows} rows, {took:?} of work, day read in {read:?}, memory {before:.0} → {:.0} MB",
        first / 1024, size / 1024 / 1024, rss());
    assert!(size < 64 * 1024 * 1024, "{size}");
    assert!(rows >= 40_000, "{rows}");
    assert!(took.as_secs() < 60);
    // the bound holds: ten times too much for it is cut, the newest stays
    let (d2, small) = (
        Dir::new("full"),
        HistorySettings {
            max_mb: 16,
            ..Default::default()
        },
    );
    let (h, r) = open(&d2, small);
    let big = "x".repeat(4000);
    for i in 0..6000i64 {
        r.observe(
            "ConfigMap",
            &object(
                "ConfigMap",
                &format!("c{}", i % 1000),
                json!({"data": {"f": format!("{big}{i}")}}),
                t - 40 * DAY,
            ),
            i < 1000,
            t + i,
        );
        if i % 500 == 0 {
            h.store.purge(t - DAY).unwrap();
        }
    }
    h.store.purge(t - DAY).unwrap();
    let on_disk: u64 = std::fs::read_dir(&d2.0)
        .unwrap()
        .map(|e| e.unwrap().metadata().unwrap().len())
        .sum();
    assert!(on_disk < 20 * 1024 * 1024, "{on_disk}");
    let kept = h.store.between("ctx", 0, now()).unwrap();
    assert!(
        !kept.is_empty() && kept[0].at >= t + 5990,
        "the newest is kept"
    );
}
