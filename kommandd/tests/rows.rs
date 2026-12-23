//! Pure table view: filter, sort, page. No cluster needed.

use kommandd::tables::rows::{view, Column, Query, Row};
use serde_json::{json, Value};

fn col(name: &str) -> Column {
    Column {
        name: name.into(),
        r#type: "string".into(),
        priority: 0,
    }
}

fn columns() -> Vec<Column> {
    ["Name", "Ready", "Status", "Restarts", "Age"]
        .into_iter()
        .map(col)
        .collect()
}

fn row(name: &str, status: &str, restarts: &str, age: &str, created: i64) -> Row {
    Row {
        uid: format!("uid-{name}"),
        name: name.into(),
        namespace: Some("default".into()),
        cells: vec![
            json!(name),
            json!("1/1"),
            json!(status),
            json!(restarts),
            json!(age),
        ],
        created: Some(created),
        read_at: 0,
        resource_version: "1".into(),
    }
}

fn names(rows: &[Row]) -> Vec<&str> {
    rows.iter().map(|r| r.name.as_str()).collect()
}

fn q(qs: &str) -> Query {
    Query::parse(qs, &columns()).unwrap()
}

#[test]
fn filter_matches_any_cell_case_insensitive() {
    let rows = vec![
        row("api", "Running", "0", "1h", 100),
        row("worker", "CrashLoopBackOff", "7", "1h", 100),
        row("db", "Pending", "0", "1h", 100),
    ];
    let page = view(&rows, &q("filter=crash"));
    assert_eq!(page.total, 1);
    assert_eq!(names(&page.rows), ["worker"]);
    // regex, and the namespace (not a cell when listing all namespaces) matches too
    assert_eq!(view(&rows, &q("filter=^(api|db)$")).total, 2);
    assert_eq!(view(&rows, &q("filter=DEFAULT")).total, 3);
    // one object among its namesakes: "namespace/name"
    let mut two = vec![
        row("db", "Running", "0", "1h", 100),
        row("db", "Running", "0", "1h", 100),
    ];
    two[1].namespace = Some("prod".into());
    let page = view(&two, &q("filter=^(prod/db)$"));
    assert_eq!(
        (page.total, page.rows[0].namespace.as_deref()),
        (1, Some("prod"))
    );
    // empty filter = no filter
    assert_eq!(view(&rows, &q("filter=")).total, 3);
}

#[test]
fn bad_regex_is_plain_error() {
    let err = Query::parse("filter=[", &columns()).unwrap_err();
    assert_eq!(err.message, "Invalid filter: unclosed bracket");
    assert!(err.message.starts_with("Invalid filter"));
    assert!(!err.raw.is_empty());
    let err = Query::parse("filter=(a", &columns()).unwrap_err();
    assert!(
        err.message.starts_with("Invalid filter: "),
        "{}",
        err.message
    );
}

#[test]
fn numeric_sort() {
    let rows = vec![
        row("a", "Running", "10", "1h", 100),
        row("b", "Running", "9", "1h", 100),
        row("c", "Running", "2 (5m ago)", "1h", 100),
        row("d", "Running", "n/a", "1h", 100),
    ];
    let page = view(&rows, &q("sort=Restarts"));
    assert_eq!(names(&page.rows), ["c", "b", "a", "d"]);
    let page = view(&rows, &q("sort=restarts&desc=1"));
    assert_eq!(names(&page.rows), ["d", "a", "b", "c"]);
}

#[test]
fn age_sorts_by_timestamp() {
    // As strings "2d" < "5h"; by creation time the 5h-old row is younger.
    let rows = vec![
        row("old", "Running", "0", "2d", 1_000),
        row("young", "Running", "0", "5h", 200_000),
        row("mid", "Running", "0", "20h", 100_000),
    ];
    let page = view(&rows, &q("sort=Age"));
    assert_eq!(names(&page.rows), ["young", "mid", "old"]);
    let page = view(&rows, &q("sort=Age&desc=1"));
    assert_eq!(names(&page.rows), ["old", "mid", "young"]);
}

#[test]
fn page_past_end_is_empty() {
    let rows: Vec<Row> = (0..10)
        .map(|i| row(&format!("p{i}"), "Running", "0", "1h", 100))
        .collect();
    let page = view(&rows, &q("offset=20"));
    assert!(page.rows.is_empty());
    assert_eq!(page.total, 10);
    let page = view(&rows, &q("offset=8&limit=5"));
    assert_eq!(names(&page.rows), ["p8", "p9"]);
}

#[test]
fn limit_is_clamped() {
    let rows: Vec<Row> = (0..1200)
        .map(|i| row(&format!("p{i:04}"), "Running", "0", "1h", 100))
        .collect();
    let page = view(&rows, &q("limit=5000"));
    assert_eq!(page.rows.len(), 500);
    assert_eq!(page.total, 1200);
    // default page size is 200
    assert_eq!(view(&rows, &q("")).rows.len(), 200);
}

#[test]
fn default_order_is_namespace_then_name_and_unknown_sort_is_ignored() {
    let mut rows = vec![
        row("b", "Running", "0", "1h", 100),
        row("a", "Running", "0", "1h", 100),
    ];
    rows[0].namespace = Some("x".into());
    assert_eq!(names(&view(&rows, &q("")).rows), ["a", "b"]);
    assert_eq!(names(&view(&rows, &q("sort=Nope")).rows), ["a", "b"]);
}

#[test]
fn mixed_cells_sort_without_panicking() {
    // Numbers first, then text: a total order even with values like "1x".
    let vals: [Value; 6] = [
        json!("10"),
        json!("9"),
        json!("1x"),
        json!(3),
        Value::Null,
        json!("b"),
    ];
    let rows: Vec<Row> = vals
        .iter()
        .enumerate()
        .map(|(i, v)| {
            let mut r = row(&format!("r{i}"), "Running", "0", "1h", 100);
            r.cells[3] = v.clone();
            r
        })
        .collect();
    let page = view(&rows, &q("sort=Restarts"));
    assert_eq!(names(&page.rows), ["r3", "r1", "r0", "r4", "r2", "r5"]);
}

#[test]
fn age_is_rendered_like_kubectl() {
    use kommandd::tables::rows::human_duration as h;
    let cases = [
        (-5, "0s"),
        (45, "45s"),
        (119, "119s"),
        (125, "2m5s"),
        (300, "5m"),
        (9 * 60 + 59, "9m59s"),
        (2 * 3600, "120m"), // kubectl keeps minutes below 3 h
        (3 * 3600, "3h"),
        (5 * 3600 + 30 * 60, "5h30m"),
        (20 * 3600, "20h"),
        (2 * 86400, "2d"),
        (3 * 86400 + 4 * 3600, "3d4h"),
        (413 * 86400, "413d"),
        (3 * 365 * 86400 + 10 * 86400, "3y10d"),
        (9 * 365 * 86400, "9y"),
    ];
    for (secs, want) in cases {
        assert_eq!(h(secs), want, "{secs} s");
    }
}

#[test]
fn the_age_of_the_last_restart_moves_on() {
    use kommandd::tables::rows::refresh_ago;
    let mut rows = vec![
        row("a", "Running", "7 (4h9m ago)", "5s", 0),
        row("b", "Running", "7", "5s", 0),
        row("c", "x (5s ago)", "1 (99999999999999999999y ago)", "5s", 0),
    ];
    refresh_ago(&mut rows, 3600);
    assert_eq!(rows[0].cells[3], json!("7 (5h9m ago)"));
    assert_eq!(rows[1].cells[3], json!("7"));
    assert_eq!(rows[2].cells[2], json!("x (5s ago)"));
    assert_eq!(rows[2].cells[3], json!("1 (99999999999999999999y ago)"));
}

#[test]
fn stale_age_cell_is_re_rendered_from_creation_time() {
    use kommandd::tables::rows::refresh_age;
    let now = 1_000_000;
    let mut rows = vec![
        row("a", "Running", "0", "5s", now - 2 * 3600),
        row("b", "Running", "0", "5s", now - 5 * 3600),
    ];
    rows[1].created = None; // no timestamp: the server's text stays
    refresh_age(&mut rows, 4, now);
    assert_eq!(rows[0].cells[4], json!("120m"));
    assert_eq!(rows[1].cells[4], json!("5s"));
}

#[test]
fn an_inverse_and_a_loose_filter() {
    let rows = vec![
        row("api-gateway", "Running", "0", "1h", 100),
        row("worker", "CrashLoopBackOff", "7", "1h", 100),
    ];
    assert_eq!(
        names(&view(&rows, &q("filter=!crash")).rows),
        ["api-gateway"]
    );
    assert_eq!(
        names(&view(&rows, &q("filter=-f agw")).rows),
        ["api-gateway"]
    );
    assert_eq!(view(&rows, &q("filter=-f wga")).total, 0); // in that order
    assert_eq!(view(&rows, &q("filter=!")).total, 2); // still being typed
    assert!(Query::parse("filter=!(", &columns()).is_err());
}

#[test]
fn only_the_faults_and_how_many_are_hidden() {
    let mut rows = vec![
        row("well", "Running", "0", "1h", 100),
        row("done", "Completed", "0", "1h", 100),
        row("half", "Running", "0", "1h", 100),
        row("crash", "CrashLoopBackOff", "7", "1h", 100),
    ];
    rows[1].cells[1] = json!("0/1"); // over: not a fault
    rows[2].cells[1] = json!("1/2");
    let page = view(&rows, &q("faults=true"));
    assert_eq!(names(&page.rows), ["crash", "half"]);
    assert_eq!((page.total, page.hidden), (2, 2));
    // the filter first: what it leaves out is not "well"
    assert_eq!(view(&rows, &q("faults=true&filter=half")).hidden, 0);

    // a DaemonSet counts, a condition says True
    let of = |names: &[&str], cells: Value| {
        let c: Vec<Column> = names.iter().map(|n| col(n)).collect();
        let mut r = row("x", "", "", "", 1);
        r.cells = cells.as_array().unwrap().clone();
        view(&[r], &Query::parse("faults=1", &c).unwrap()).total
    };
    let ds = ["Name", "Desired", "Ready", "Available"];
    assert_eq!(of(&ds, json!(["x", 3, 3, 3])), 0);
    assert_eq!(of(&ds, json!(["x", 3, 3, 2])), 1);
    assert_eq!(of(&["Name", "Ready"], json!(["x", "False"])), 1);
    assert_eq!(of(&["Name", "Ready"], json!(["x", "True"])), 0);
    // nothing tells: not a fault
    assert_eq!(of(&["Name", "Data"], json!(["x", 3])), 0);
}

#[test]
fn every_kind_of_workload_in_one_table() {
    use kommandd::tables::rows::{workload, workload_columns};
    let of = |kind: &str, names: &[&str], cells: Value| {
        let c: Vec<Column> = names.iter().map(|n| col(n)).collect();
        let mut r = row("x", "", "", "", 1);
        r.cells = cells.as_array().unwrap().clone();
        let r = workload(kind, &c, r);
        let bad = view(
            std::slice::from_ref(&r),
            &Query::parse("faults=1", &workload_columns()).unwrap(),
        )
        .total;
        format!(
            "{} {} {}",
            r.cells[2].as_str().unwrap(),
            r.cells[3].as_str().unwrap(),
            bad
        )
    };
    let dep = ["Name", "Ready", "Age"];
    assert_eq!(
        of("Deployment", &dep, json!(["x", "2/2", "1d"])),
        "2/2 Running 0"
    );
    assert_eq!(
        of("StatefulSet", &dep, json!(["x", "1/2", "1d"])),
        "1/2 Not ready 1"
    );
    assert_eq!(
        of("Deployment", &dep, json!(["x", "0/0", "1d"])),
        "0/0 Stopped 0"
    );
    assert_eq!(
        of(
            "DaemonSet",
            &["Name", "Desired", "Ready"],
            json!(["x", 3, 2])
        ),
        "2/3 Not ready 1"
    );
    let job = ["Name", "Status", "Completions"];
    assert_eq!(of("Job", &job, json!(["x", "Failed", "0/1"])), " Failed 1");
    assert_eq!(
        of("Job", &job, json!(["x", "Running", "0/1"])),
        " Running 0"
    );
    assert_eq!(
        of("Job", &job, json!(["x", "Complete", "1/1"])),
        "1/1 Complete 0"
    );
    let cron = ["Name", "Suspend", "Last Schedule"];
    assert_eq!(
        of("CronJob", &cron, json!(["x", "False", "5m"])),
        " Scheduled, last run 5m ago 0"
    );
    assert_eq!(
        of("CronJob", &cron, json!(["x", "True", "<none>"])),
        " Suspended 0"
    );
}
