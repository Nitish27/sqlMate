//! Redis and Valkey against real servers. Needs the smoke Compose stack and SQLMATE_SMOKE=1.
//!
//! Databases 0 and 3 belong to `keyspace_counts_the_keys_of_each_database`; other tests only read.
use serde_json::{json, Value};
use sqlmate_db_lib::core::connection_manager::{inspect_ssh_host_key, ConnectionManager};
use sqlmate_db_lib::core::query_engine::QueryEngine;
use sqlmate_db_lib::core::ConnectionConfig;
use uuid::Uuid;

const PASSWORD: &str = "sqlmate-smoke-only";
const SERVERS: [(&str, u16); 3] = [("Redis 7.2", 16379), ("Redis 6.2", 16380), ("Valkey 8", 16381)];
const TLS_PORT: u16 = 16382;
const SSH_PORT: u16 = 12222;
const CA: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../smoke/redis-tls/ca.crt");

fn config(port: u16, extra: Value) -> ConnectionConfig {
    assert_eq!(std::env::var("SQLMATE_SMOKE").as_deref(), Ok("1"));
    let mut config = json!({
        "id": Uuid::new_v4(), "name": "redis", "db_type": "Redis",
        "host": "127.0.0.1", "port": port, "username": null, "database": null,
        "ssl_enabled": false, "ssh_enabled": false, "safety_mode": "Silent"
    });
    config.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
    serde_json::from_value(config).unwrap()
}

async fn connect(manager: &ConnectionManager, config: ConnectionConfig, password: &str) -> anyhow::Result<Uuid> {
    let id = config.id;
    manager.connect(config, Some(password.into())).await?;
    Ok(id)
}

/// A client of its own, to set up data the way another program would.
async fn direct(port: u16, db: u32) -> redis::aio::MultiplexedConnection {
    let client = redis::Client::open(format!("redis://:{PASSWORD}@127.0.0.1:{port}/{db}")).unwrap();
    client.get_multiplexed_async_connection().await.unwrap()
}

#[tokio::test]
#[ignore = "requires the smoke Compose stack"]
async fn connects_with_a_password_and_with_an_acl_user() {
    let manager = ConnectionManager::new();
    for (server, port) in SERVERS {
        let id = connect(&manager, config(port, json!({})), PASSWORD).await.unwrap_or_else(|error| panic!("{server}: {error}"));
        manager.disconnect(&id).await.unwrap();
    }
    for user in ["sqlmate_smoke", "default"] {
        let id = connect(&manager, config(16379, json!({ "username": user })), PASSWORD).await.unwrap();
        manager.disconnect(&id).await.unwrap();
    }
    // This user may not run CONFIG, so the usual 16 databases are assumed.
    let id = connect(&manager, config(16379, json!({ "username": "limited" })), PASSWORD).await.unwrap();
    assert_eq!(QueryEngine::get_databases(&manager, &id).await.unwrap().len(), 16);
    manager.disconnect(&id).await.unwrap();
}

#[tokio::test]
#[ignore = "requires the smoke Compose stack"]
async fn a_wrong_password_fails_without_showing_it() {
    let manager = ConnectionManager::new();
    let secret = "wrong-secret-4711";
    for (server, port) in SERVERS {
        let error = connect(&manager, config(port, json!({})), secret).await.unwrap_err().to_string();
        assert!(error.contains("WRONGPASS"), "{server}: {error}");
        assert!(!error.contains(secret), "{server}: {error}");
    }
    let error = manager.test_connection(config(16379, json!({ "username": "sqlmate_smoke" })), Some(secret.into())).await.unwrap_err();
    assert!(!error.to_string().contains(secret), "{error}");
}

#[tokio::test]
#[ignore = "requires the smoke Compose stack"]
async fn keyspace_counts_the_keys_of_each_database() {
    for (server, port) in SERVERS {
        let mut db0 = direct(port, 0).await;
        let mut db3 = direct(port, 3).await;
        let _: () = redis::cmd("FLUSHDB").query_async(&mut db0).await.unwrap();
        let _: () = redis::cmd("FLUSHDB").query_async(&mut db3).await.unwrap();
        for n in 0..5 {
            let _: () = redis::cmd("SET").arg(format!("user:{n}")).arg(n).query_async(&mut db0).await.unwrap();
        }
        let _: () = redis::cmd("SET").arg("session").arg("x").arg("EX").arg(600).query_async(&mut db3).await.unwrap();
        let _: () = redis::cmd("RPUSH").arg("queue").arg("a").query_async(&mut db3).await.unwrap();

        let manager = ConnectionManager::new();
        let id = connect(&manager, config(port, json!({})), PASSWORD).await.unwrap();
        // The way the sidebar asks for it.
        let keyspace = QueryEngine::get_keyspace(&manager, &id).await.unwrap();
        assert_eq!(keyspace.databases.len(), 16, "{server}");
        assert_eq!((keyspace.databases[0].keys, keyspace.databases[0].expires), (5, 0), "{server}");
        assert_eq!((keyspace.databases[3].keys, keyspace.databases[3].expires), (2, 1), "{server}");
        assert_eq!(keyspace.databases[5].keys, 0, "{server}");
        assert!(!keyspace.old_server, "{server}");
        let databases = QueryEngine::get_databases(&manager, &id).await.unwrap();
        assert_eq!(databases.first().map(String::as_str), Some("0"), "{server}");
        assert_eq!(databases.len(), 16, "{server}");
        manager.disconnect(&id).await.unwrap();
    }
}

#[tokio::test]
#[ignore = "requires the smoke Compose stack"]
async fn sql_is_refused_on_a_redis_connection() {
    let manager = ConnectionManager::new();
    let id = connect(&manager, config(16379, json!({})), PASSWORD).await.unwrap();
    let error = QueryEngine::get_tables(&manager, &id).await.unwrap_err();
    assert_eq!(error.to_string(), "This connection does not use SQL.");
    manager.disconnect(&id).await.unwrap();
}

#[tokio::test]
#[ignore = "requires the smoke Compose stack"]
async fn connects_through_an_ssh_tunnel() {
    let manager = ConnectionManager::new();
    let config = config(6379, json!({
        // Only the SSH server can resolve this name.
        "host": "redis",
        "ssh_enabled": true, "ssh_host": "127.0.0.1", "ssh_port": SSH_PORT,
        "ssh_username": "tunnel", "ssh_auth_method": "password", "ssh_password": PASSWORD,
        "ssh_host_fingerprint": inspect_ssh_host_key("127.0.0.1", SSH_PORT).await.unwrap()
    }));
    let id = connect(&manager, config, PASSWORD).await.unwrap();
    let keyspace = manager.key_value_driver(&id).await.unwrap().keyspace().await.unwrap();
    assert_eq!(keyspace.databases.len(), 16);
    manager.disconnect(&id).await.unwrap();
}

#[tokio::test]
#[ignore = "requires the smoke Compose stack"]
async fn tls_trusts_only_the_given_certificate_authority() {
    let manager = ConnectionManager::new();
    let trusted = config(TLS_PORT, json!({ "host": "localhost", "ssl_enabled": true, "ssl_mode": "verify-full", "ssl_ca_path": CA }));
    let id = connect(&manager, trusted, PASSWORD).await.unwrap();
    assert_eq!(manager.key_value_driver(&id).await.unwrap().keyspace().await.unwrap().databases.len(), 16);
    manager.disconnect(&id).await.unwrap();

    let untrusted = config(TLS_PORT, json!({ "host": "localhost", "ssl_enabled": true, "ssl_mode": "verify-full" }));
    let error = connect(&manager, untrusted, PASSWORD).await.unwrap_err().to_string();
    assert!(error.to_lowercase().contains("certificate"), "{error}");
}

#[tokio::test]
#[ignore = "requires the smoke Compose stack"]
async fn switching_database_checks_the_index() {
    let manager = ConnectionManager::new();
    let id = connect(&manager, config(16379, json!({})), PASSWORD).await.unwrap();
    manager.switch_database(&id, "3").await.unwrap();
    assert_eq!(manager.get_config(&id).await.unwrap().database.as_deref(), Some("3"));
    assert!(manager.switch_database(&id, "99").await.is_err());
    assert!(manager.switch_database(&id, "x").await.is_err());
    // Requests carry their own database, so approvals are not tied to the default one.
    assert_eq!(manager.execution_context(&id).await.unwrap().0, "");
    manager.disconnect(&id).await.unwrap();
}
