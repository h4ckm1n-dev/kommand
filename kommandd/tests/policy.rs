use std::time::{Duration, Instant};

use kommandd::config::{ClusterSettings, Confirm, Mode};
use kommandd::kube::Kube;
use kommandd::policy::{check, resolve, ActionKind, ConfirmGiven, Policy, Refusal};

fn given(confirmed: bool, typed: Option<&str>) -> ConfirmGiven {
    ConfirmGiven {
        confirmed,
        typed: typed.map(String::from),
    }
}

fn pol(mode: Mode, confirm: Confirm) -> Policy {
    Policy {
        mode,
        confirm,
        prod: false,
    }
}

#[test]
fn matrix_mode_confirm_prod_kind() {
    use ActionKind::*;
    let modes = [Mode::ReadOnly, Mode::Normal];
    let confirms = [Confirm::Normal, Confirm::Strict];
    for mode in modes {
        for confirm in confirms {
            for prod in [false, true] {
                for kind in [Read, Write, Danger, Terminal] {
                    let p = Policy {
                        mode,
                        confirm,
                        prod,
                    };
                    let strict = confirm == Confirm::Strict || prod;
                    let ctx = format!("{p:?} {kind:?}");
                    let none = given(false, None);
                    let ok_name = given(false, Some("obj"));
                    let click = given(true, None);
                    // Read: always allowed.
                    if kind == Read {
                        assert_eq!(check(&p, kind, "obj", &none), Ok(()), "{ctx}");
                        assert_eq!(check(&p, kind, "", &none), Ok(()), "{ctx}");
                        continue;
                    }
                    // Read-only blocks everything else, whatever was typed.
                    if mode == Mode::ReadOnly {
                        assert_eq!(
                            check(&p, kind, "obj", &ok_name),
                            Err(Refusal::ReadOnly),
                            "{ctx}"
                        );
                        continue;
                    }
                    // Empty name never passes, even typed "" under strict.
                    assert_eq!(
                        check(&p, kind, "", &given(true, Some(""))),
                        Err(Refusal::MissingObject),
                        "{ctx}"
                    );
                    if strict {
                        assert_eq!(check(&p, kind, "obj", &ok_name), Ok(()), "{ctx}");
                        for bad in [&none, &click, &given(true, Some("nope"))] {
                            assert_eq!(
                                check(&p, kind, "obj", bad),
                                Err(Refusal::NeedsConfirm {
                                    level: Confirm::Strict,
                                    expect: Some("obj".into())
                                }),
                                "{ctx}"
                            );
                        }
                    } else if kind == Terminal {
                        assert_eq!(check(&p, kind, "obj", &none), Ok(()), "{ctx}");
                    } else {
                        assert_eq!(check(&p, kind, "obj", &click), Ok(()), "{ctx}");
                        assert_eq!(
                            check(&p, kind, "obj", &none),
                            Err(Refusal::NeedsConfirm {
                                level: Confirm::Normal,
                                expect: None
                            }),
                            "{ctx}"
                        );
                    }
                }
            }
        }
    }
}

#[test]
fn default_is_normal() {
    assert_eq!(
        resolve("orbstack", None),
        Policy {
            mode: Mode::Normal,
            confirm: Confirm::Normal,
            prod: false
        }
    );
}

#[test]
fn prod_name_is_strict() {
    let p = resolve("eks-prod-eu", None);
    assert!(p.prod && p.confirm == Confirm::Strict);
    assert!(resolve("EKS-PROD", None).prod);
}

#[test]
fn explicit_prod_flag() {
    let s = ClusterSettings {
        prod: Some(true),
        ..Default::default()
    };
    let p = resolve("acme-cloud", Some(&s));
    assert!(p.prod && p.confirm == Confirm::Strict);
    // explicit false beats the name heuristic; prod overrides confirm="normal"
    let s = ClusterSettings {
        prod: Some(false),
        ..Default::default()
    };
    assert!(!resolve("prod-x", Some(&s)).prod);
    let s = ClusterSettings {
        mode: Some(Mode::ReadOnly),
        confirm: Some(Confirm::Normal),
        ..Default::default()
    };
    let p = resolve("prod-x", Some(&s));
    assert_eq!(
        (p.mode, p.confirm, p.prod),
        (Mode::ReadOnly, Confirm::Strict, true)
    );
    // an explicit prod with confirm = "normal" is still reported strict (as check() enforces)
    let s = ClusterSettings {
        prod: Some(true),
        confirm: Some(Confirm::Normal),
        ..Default::default()
    };
    assert_eq!(resolve("acme-cloud", Some(&s)).confirm, Confirm::Strict);
    // off prod, an explicit confirm is kept
    let s = ClusterSettings {
        confirm: Some(Confirm::Strict),
        ..Default::default()
    };
    assert_eq!(resolve("dev", Some(&s)).confirm, Confirm::Strict);
}

#[test]
fn read_only_blocks_write_danger_terminal() {
    let p = pol(Mode::ReadOnly, Confirm::Normal);
    for k in [ActionKind::Write, ActionKind::Danger, ActionKind::Terminal] {
        assert_eq!(
            check(&p, k, "x", &given(true, Some("x"))),
            Err(Refusal::ReadOnly)
        );
    }
    assert_eq!(
        check(&p, ActionKind::Read, "x", &given(false, None)),
        Ok(())
    );
}

#[test]
fn strict_needs_typed_name() {
    let p = pol(Mode::Normal, Confirm::Strict);
    let need = Err(Refusal::NeedsConfirm {
        level: Confirm::Strict,
        expect: Some("billing-worker".into()),
    });
    assert_eq!(
        check(&p, ActionKind::Danger, "billing-worker", &given(true, None)),
        need
    );
    assert_eq!(
        check(
            &p,
            ActionKind::Danger,
            "billing-worker",
            &given(true, Some("x"))
        ),
        need
    );
    assert_eq!(
        check(
            &p,
            ActionKind::Danger,
            "billing-worker",
            &given(false, Some("billing-worker"))
        ),
        Ok(())
    );
}

#[test]
fn normal_needs_confirmed() {
    let p = pol(Mode::Normal, Confirm::Normal);
    let need = Err(Refusal::NeedsConfirm {
        level: Confirm::Normal,
        expect: None,
    });
    for k in [ActionKind::Danger, ActionKind::Write] {
        assert_eq!(check(&p, k, "x", &given(false, None)), need);
        assert_eq!(check(&p, k, "x", &given(true, None)), Ok(()));
    }
    assert_eq!(
        check(&p, ActionKind::Read, "x", &given(false, None)),
        Ok(())
    );
}

#[test]
fn refusal_http_shape() {
    use axum::response::IntoResponse;
    assert_eq!(Refusal::ReadOnly.into_response().status(), 403);
    let r = Refusal::NeedsConfirm {
        level: Confirm::Strict,
        expect: Some("a".into()),
    };
    assert_eq!(r.into_response().status(), 412);
}

#[tokio::test]
async fn unreachable_context_reports_fast() {
    let yaml = r#"
apiVersion: v1
kind: Config
current-context: dead
clusters:
- name: dead
  cluster: {server: "https://127.0.0.1:1", insecure-skip-tls-verify: true}
contexts:
- name: dead
  context: {cluster: dead, user: u}
users:
- name: u
  user: {token: abc}
"#;
    let kube = Kube::from_kubeconfig_yaml(yaml).unwrap();
    assert_eq!(kube.contexts(), vec!["dead".to_string()]);
    assert_eq!(kube.current().as_deref(), Some("dead"));
    let t = Instant::now();
    let st = kube.probe("dead").await;
    assert!(t.elapsed() < Duration::from_secs(5));
    assert!(!st.reachable);
    assert!(st.message.unwrap().starts_with("Cluster unreachable"));
}
