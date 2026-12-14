//! SSH tunnels against a real server. Needs the smoke Compose stack and SQLMATE_SMOKE=1.
use serde_json::{json, Value};
use sqlmate_db_lib::core::connection_manager::{inspect_ssh_host_key, ConnectionManager};
use sqlmate_db_lib::core::query_engine::QueryEngine;
use sqlmate_db_lib::core::ConnectionConfig;
use sqlmate_db_lib::core::tab_session::{QueryEvent, QueryRun};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

const SSH_PORT: u16 = 12222;

async fn config(extra: Value) -> ConnectionConfig {
    assert_eq!(std::env::var("SQLMATE_SMOKE").as_deref(), Ok("1"));
    let mut config = json!({
        "id": Uuid::new_v4(), "name": "tunnel", "db_type": "Postgres",
        // Only the SSH server can resolve this name.
        "host": "postgres", "port": 5432,
        "username": "sqlmate_smoke", "database": "sqlmate_smoke",
        "ssl_enabled": false, "ssh_enabled": true, "ssh_host": "127.0.0.1", "ssh_port": SSH_PORT,
        "ssh_username": "tunnel", "ssh_auth_method": "password",
        "ssh_password": "sqlmate-smoke-only", "safety_mode": "Silent",
        "ssh_host_fingerprint": inspect_ssh_host_key("127.0.0.1", SSH_PORT).await.unwrap()
    });
    config.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
    serde_json::from_value(config).unwrap()
}

async fn connect(manager: &ConnectionManager, extra: Value) -> anyhow::Result<Uuid> {
    let config = config(extra).await;
    let id = config.id;
    manager.connect(config, Some("sqlmate-smoke-only".into())).await?;
    Ok(id)
}

#[tokio::test]
#[ignore = "requires the smoke Compose stack"]
async fn the_saved_fingerprint_of_existing_users_stays_valid() {
    // Earlier versions saved the key that libssh2 prefers: ECDSA, then Ed25519, then RSA.
    let keys = std::process::Command::new("ssh-keyscan")
        .args(["-t", "ecdsa", "-p", "12222", "127.0.0.1"])
        .output()
        .unwrap();
    let path = tempfile::NamedTempFile::new().unwrap();
    std::fs::write(&path, keys.stdout).unwrap();
    let listed = std::process::Command::new("ssh-keygen")
        .args(["-l", "-f"])
        .arg(path.path())
        .output()
        .unwrap();
    let listed = String::from_utf8(listed.stdout).unwrap();
    let observed = inspect_ssh_host_key("127.0.0.1", SSH_PORT).await.unwrap();
    assert!(listed.contains(&observed), "{observed} is not in {listed}");
}

#[tokio::test]
#[ignore = "requires the smoke Compose stack"]
async fn large_results_arrive_complete_over_several_channels() {
    let manager = ConnectionManager::new();
    let id = connect(&manager, json!({})).await.unwrap();
    let start = Instant::now();
    // About 40 MB each, at the same time.
    let sql = "SELECT n, repeat(md5(n::text), 32) FROM generate_series(1, 40000) n";
    let results = futures::future::join_all(
        (0..3).map(|_| QueryEngine::execute_query(&manager, &id, sql, None, None)),
    )
    .await;
    for result in results {
        let rows = result.unwrap().rows;
        assert_eq!(rows.len(), 40_000);
        assert!(rows.iter().all(|row| row[1].as_str().unwrap().len() == 1024));
    }
    println!("120 MB in {:?}", start.elapsed());
    assert!(start.elapsed() < Duration::from_secs(60));
}

fn make_key(dir: &tempfile::TempDir, kind: &str, passphrase: &str) -> String {
    let path = dir.path().join(format!("{kind}-{}", passphrase.len()));
    let made = std::process::Command::new("ssh-keygen")
        .args(["-q", "-t", kind, "-N", passphrase, "-f"])
        .arg(&path)
        .status()
        .unwrap();
    assert!(made.success());
    path.to_str().unwrap().to_string()
}

#[tokio::test]
#[ignore = "requires the smoke Compose stack"]
async fn every_sign_in_method_works_and_says_what_is_wrong() {
    let manager = ConnectionManager::new();
    let dir = tempfile::tempdir().unwrap();
    for kind in ["ed25519", "rsa", "ecdsa"] {
        for passphrase in ["", "correct horse"] {
            let key = json!({ "ssh_auth_method": "key", "ssh_private_key_path": make_key(&dir, kind, passphrase),
                "ssh_password": passphrase });
            let id = connect(&manager, key).await.unwrap_or_else(|error| panic!("{kind}: {error}"));
            QueryEngine::execute_query(&manager, &id, "SELECT 1", None, None).await.unwrap();
        }
    }
    let locked = make_key(&dir, "ed25519", "another secret");
    for (extra, reason) in [
        (json!({ "ssh_password": "wrong" }), "authentication failed"),
        (json!({ "ssh_auth_method": "key", "ssh_private_key_path": locked, "ssh_password": null }), "PASSPHRASE_REQUIRED"),
        (json!({ "ssh_auth_method": "key", "ssh_private_key_path": locked, "ssh_password": "wrong" }), "PASSPHRASE_REQUIRED"),
        (json!({ "ssh_auth_method": "key", "ssh_private_key_path": "/missing/key" }), "not found"),
        (json!({ "ssh_host_fingerprint": "SHA256:changed" }), "host key changed"),
        (json!({ "ssh_host_fingerprint": null }), "not verified"),
        (json!({ "ssh_port": 1 }), ""),
    ] {
        let error = connect(&manager, extra.clone()).await.unwrap_err().to_string();
        assert!(error.contains(reason), "{extra}: {error}");
    }
}

/// Uses its own agent, so the keys of the person running the tests are never offered.
#[cfg(unix)]
#[tokio::test]
#[ignore = "requires the smoke Compose stack"]
async fn the_ssh_agent_can_sign_in() {
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("agent");
    let mut agent = std::process::Command::new("ssh-agent").arg("-D").arg("-a").arg(&socket)
        .stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).spawn().unwrap();
    while !socket.exists() {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    std::env::set_var("SSH_AUTH_SOCK", &socket);
    let manager = ConnectionManager::new();
    let with_agent = json!({ "ssh_auth_method": "agent", "ssh_password": null });
    let empty = connect(&manager, with_agent.clone()).await.unwrap_err().to_string();
    for kind in ["rsa", "ed25519"] {
        let added = std::process::Command::new("ssh-add").arg("-q").arg(make_key(&dir, kind, ""))
            .env("SSH_AUTH_SOCK", &socket).status().unwrap();
        assert!(added.success());
    }
    let connected = connect(&manager, with_agent).await;
    agent.kill().unwrap();
    agent.wait().unwrap();
    assert!(empty.contains("has no keys"), "{empty}");
    connected.unwrap();
}

// The app uses several threads too. With one, decoding the discarded rows delays the tunnel.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires the smoke Compose stack"]
async fn stopping_a_huge_result_does_not_stall_the_tunnel() {
    let manager = ConnectionManager::new();
    let id = connect(&manager, json!({})).await.unwrap();
    let (token, rows) = (CancellationToken::new(), AtomicUsize::new(0));
    // 20 GB, so finishing in time proves that the server was told to stop.
    let run = QueryRun {
        connection_id: id, session_id: Uuid::new_v4(), query_id: Uuid::new_v4(), parameters: None, read_only: false,
        sql: "SELECT generate_series(1, 20000000), repeat('x', 1000)",
    };
    let emit = |event| {
        if let QueryEvent::Batch(batch) = event {
            rows.fetch_add(batch.rows.len(), Ordering::Relaxed);
        }
        Ok(())
    };
    let start = Instant::now();
    let (streamed, other) = tokio::join!(
        QueryEngine::execute_query_streaming(&manager, &run, &token, &emit),
        async {
            tokio::time::sleep(Duration::from_millis(800)).await;
            let asked = Instant::now();
            QueryEngine::execute_query(&manager, &id, "SELECT 1", None, None).await.unwrap();
            let other = asked.elapsed();
            token.cancel();
            other
        }
    );
    streamed.unwrap();
    println!("other tab waited {other:?}; stopped after {:?}; {rows:?} rows shown", start.elapsed());
    assert!(other < Duration::from_millis(1500), "another tab waited {other:?}");
    assert!(start.elapsed() < Duration::from_secs(5), "took {:?}", start.elapsed());
    assert!(rows.load(Ordering::Relaxed) > 0);
}

#[tokio::test]
#[ignore = "requires the smoke Compose stack"]
async fn the_tunnel_recovers_after_its_ssh_session_ends() {
    let manager = ConnectionManager::new();
    let id = connect(&manager, json!({ "ssh_username": "dropped" })).await.unwrap();
    QueryEngine::execute_query(&manager, &id, "SELECT 1", None, None).await.unwrap();
    // Only this test signs in as this user, so the tests running beside it keep their sessions.
    let killed = std::process::Command::new("docker")
        .args(["exec", "sqlmate-smoke-ssh-1", "pkill", "-u", "dropped"])
        .status()
        .unwrap();
    assert!(killed.success());
    tokio::time::sleep(Duration::from_millis(500)).await;
    let rows = QueryEngine::execute_query(&manager, &id, "SELECT 2", None, None).await.unwrap().rows;
    assert_eq!(rows[0][0], json!(2));
    manager.disconnect(&id).await.unwrap();
}
