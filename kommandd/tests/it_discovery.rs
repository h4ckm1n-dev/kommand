//! Integration: needs a real cluster. `KOMMAND_IT_CONTEXT=<ctx> cargo test -- --ignored`.
//! Never point this at production.

mod local;

use kommandd::{discovery, kube::Kube};

#[tokio::test]
#[ignore = "needs KOMMAND_IT_CONTEXT"]
async fn discovery_lists_core_resources() {
    let ctx = local::context();
    let kube = Kube::from_kubeconfig().unwrap();
    let list = kube.resources(&ctx, true).await.unwrap();

    let pods = discovery::find(&list, "pods").unwrap();
    assert_eq!(pods.id, "v1/pods");
    assert!(pods.namespaced);
    let nodes = discovery::find(&list, "nodes").unwrap();
    assert_eq!(nodes.id, "v1/nodes");
    assert!(!nodes.namespaced);
    assert_eq!(discovery::find(&list, "po").unwrap().id, "v1/pods");
    assert_eq!(
        discovery::find(&list, "deploy").unwrap().id,
        "apps/v1/deployments"
    );
    assert!(list
        .iter()
        .all(|r| r.verbs.iter().any(|v| v == "list") && r.verbs.iter().any(|v| v == "watch")));
    assert!(list.iter().all(|r| !r.plural.contains('/')));

    // cached: second call returns the same allocation
    let again = kube.resources(&ctx, false).await.unwrap();
    assert!(std::sync::Arc::ptr_eq(&list, &again));
}
