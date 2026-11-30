//! Dropping a vault must release the data directory even while a provider is still receiving a request.
use std::time::{Duration, Instant};

use brains_ports::semantic::SemanticWork;
use brains_server::{ServerConfig, build_state};
use tokio::io::AsyncReadExt;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn given_a_held_provider_when_the_vault_closes_then_the_directory_can_reopen() {
    let dir = tempfile::tempdir().unwrap();
    drop(brains_local::create(dir.path(), "default").unwrap());
    let endpoint = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/v1/embeddings", endpoint.local_addr().unwrap());
    let config = serde_json::json!({
        "endpoints": {"test": {"url": url}}, "endpoint": "test",
        "model": "shutdown-test", "dimensions": 4, "max_requests_per_day": 2
    });
    std::fs::write(
        dir.path().join("vaults/default/semantic.json"),
        config.to_string(),
    )
    .unwrap();
    let (state, _, _) = build_state(&ServerConfig::new(dir.path())).unwrap();
    let semantic = state.vault.semantic.as_ref().unwrap().clone();
    let request = tokio::spawn(async move { semantic.reconcile(SemanticWork::All, 1).await });
    let (mut socket, _) = tokio::time::timeout(Duration::from_secs(5), endpoint.accept())
        .await
        .unwrap()
        .unwrap();
    let mut byte = [0];
    tokio::time::timeout(Duration::from_secs(5), socket.read_exact(&mut byte))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(byte, *b"P");
    request.abort();
    assert!(request.await.unwrap_err().is_cancelled());
    let started = Instant::now();
    drop(state);
    assert!(started.elapsed() < Duration::from_secs(2));
    let reopened = brains_local::open(dir.path(), "default").unwrap();
    assert!(reopened.semantic.is_some());
    drop(socket);
}
