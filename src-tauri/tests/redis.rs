//! Redis and Valkey against real servers. Needs the smoke Compose stack and SQLMATE_SMOKE=1.
//!
//! Databases 0 and 3 belong to `keyspace_counts_the_keys_of_each_database`, 5 to
//! `scanning_pages_through_matching_keys`, 6 to `reading_pages_through_every_type` and 7 to
//! `binary_key_names_survive_the_round_trip`. No test writes to database 15; other tests only read.
use serde_json::{json, Value};
use sqlmate_db_lib::core::connection_manager::{inspect_ssh_host_key, ConnectionManager};
use sqlmate_db_lib::core::query_engine::QueryEngine;
use sqlmate_db_lib::core::key_value::{Bytes, KeyContent, KeyRead, ReadRequest, ScanRequest, StreamEntry};
use sqlmate_db_lib::core::ConnectionConfig;
use std::collections::HashSet;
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
        assert_eq!(keyspace.databases[15].keys, 0, "{server}");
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

async fn flushed(port: u16, db: u32) -> redis::aio::MultiplexedConnection {
    let mut connection = direct(port, db).await;
    let _: () = redis::cmd("FLUSHDB").query_async(&mut connection).await.unwrap();
    connection
}

fn scan_request(db: u32, cursor: &str, pattern: &str, kind: Option<&str>) -> ScanRequest {
    ScanRequest { db, cursor: cursor.into(), pattern: pattern.into(), kind: kind.map(Into::into) }
}

fn text(bytes: &Bytes) -> String {
    match bytes {
        Bytes::Text(text) => text.clone(),
        Bytes::Base64(_) => panic!("expected text, got {bytes:?}"),
    }
}

#[tokio::test]
#[ignore = "requires the smoke Compose stack"]
async fn scanning_pages_through_matching_keys() {
    for (server, port) in SERVERS {
        let mut setup = flushed(port, 5).await;
        let mut pipe = redis::pipe();
        for n in 0..1000 {
            pipe.cmd("SET").arg(format!("user:{n}")).arg(n).ignore();
        }
        for n in 0..10 {
            pipe.cmd("HSET").arg(format!("other:{n}")).arg("field").arg("value").ignore();
        }
        let _: () = pipe.query_async(&mut setup).await.unwrap();

        let manager = ConnectionManager::new();
        let id = connect(&manager, config(port, json!({})), PASSWORD).await.unwrap();
        let mut cursor = "0".to_string();
        let mut seen = HashSet::new();
        let mut pages = 0;
        loop {
            let page = QueryEngine::scan_keys(&manager, &id, &scan_request(5, &cursor, "user:*", None)).await.unwrap();
            assert_eq!(page.total, 1010, "{server}");
            let names: Vec<String> = page.keys.iter().map(|key| text(&key.key)).collect();
            assert_eq!(names.iter().collect::<HashSet<_>>().len(), names.len(), "{server}: a page repeats a key");
            for key in &page.keys {
                assert_eq!((key.kind.as_str(), key.ttl_ms), ("string", None), "{server}");
                assert!(key.size.is_some_and(|size| (1..=3).contains(&size)), "{server}: {key:?}");
            }
            // SCAN may return a key on two pages while the server resizes; the interface merges pages.
            seen.extend(names);
            pages += 1;
            cursor = page.cursor;
            if cursor == "0" {
                break;
            }
            assert!(pages < 100, "{server}: the scan does not end");
        }
        let expected: HashSet<String> = (0..1000).map(|n| format!("user:{n}")).collect();
        assert_eq!(seen, expected, "{server}");

        let hashes = QueryEngine::scan_keys(&manager, &id, &scan_request(5, "0", "*", Some("hash"))).await.unwrap();
        let mut found: Vec<String> = hashes.keys.iter().map(|key| text(&key.key)).collect();
        let mut cursor = hashes.cursor;
        while cursor != "0" {
            let page = QueryEngine::scan_keys(&manager, &id, &scan_request(5, &cursor, "*", Some("hash"))).await.unwrap();
            found.extend(page.keys.iter().map(|key| text(&key.key)));
            cursor = page.cursor;
        }
        found.sort();
        found.dedup();
        assert_eq!(found, (0..10).map(|n| format!("other:{n}")).collect::<std::collections::BTreeSet<_>>().into_iter().collect::<Vec<_>>(), "{server}");

        let exact = QueryEngine::scan_keys(&manager, &id, &scan_request(5, "0", "user:42", None)).await.unwrap();
        assert_eq!(exact.cursor, "0", "{server}");
        assert_eq!(exact.keys.iter().map(|key| text(&key.key)).collect::<Vec<_>>(), ["user:42"], "{server}");
        assert_eq!(exact.keys[0].size, Some(2), "{server}");
        let wrong_type = QueryEngine::scan_keys(&manager, &id, &scan_request(5, "0", "user:42", Some("hash"))).await.unwrap();
        assert!(wrong_type.keys.is_empty(), "{server}");
        let missing = QueryEngine::scan_keys(&manager, &id, &scan_request(5, "0", "user:missing", None)).await.unwrap();
        assert!(missing.keys.is_empty(), "{server}");
        manager.disconnect(&id).await.unwrap();
    }
}

#[tokio::test]
#[ignore = "requires the smoke Compose stack"]
async fn binary_key_names_survive_the_round_trip() {
    for (server, port) in SERVERS {
        let mut setup = flushed(port, 7).await;
        let _: () = redis::cmd("SET").arg(&[0xac_u8, 0xed][..]).arg("java").query_async(&mut setup).await.unwrap();
        let manager = ConnectionManager::new();
        let id = connect(&manager, config(port, json!({})), PASSWORD).await.unwrap();
        let page = QueryEngine::scan_keys(&manager, &id, &scan_request(7, "0", "*", None)).await.unwrap();
        assert_eq!(page.keys.len(), 1, "{server}");
        assert_eq!(page.keys[0].key, Bytes::Base64("rO0=".into()), "{server}");
        let read = read(&manager, &id, 7, page.keys[0].key.clone(), None).await;
        assert!(matches!(read.content, KeyContent::String { value: Bytes::Text(ref value), .. } if value == "java"), "{server}: {read:?}");
        manager.disconnect(&id).await.unwrap();
    }
}

async fn read(manager: &ConnectionManager, id: &Uuid, db: u32, key: Bytes, cursor: Option<String>) -> KeyRead {
    QueryEngine::read_key(manager, id, &ReadRequest { db, key, cursor }).await.unwrap()
}

/// Every page of a key, first to last.
async fn read_all(manager: &ConnectionManager, id: &Uuid, key: &str) -> Vec<KeyRead> {
    let mut pages = vec![read(manager, id, 6, Bytes::Text(key.into()), None).await];
    while let Some(next) = pages.last().unwrap().next.clone() {
        pages.push(read(manager, id, 6, Bytes::Text(key.into()), Some(next)).await);
        assert!(pages.len() < 50, "{key}: the pages do not end");
    }
    pages
}

#[tokio::test]
#[ignore = "requires the smoke Compose stack"]
async fn reading_pages_through_every_type() {
    for (server, port) in SERVERS {
        let mut setup = flushed(port, 6).await;
        let mut pipe = redis::pipe();
        for n in 0..250 {
            pipe.cmd("HSET").arg("hash").arg(format!("f{n}")).arg(format!("v{n}")).ignore();
            pipe.cmd("RPUSH").arg("list").arg(format!("item{n}")).ignore();
            pipe.cmd("SADD").arg("set").arg(format!("m{n}")).ignore();
            pipe.cmd("ZADD").arg("zset").arg(n).arg(format!("z{n}")).ignore();
            pipe.cmd("XADD").arg("stream").arg(format!("1-{}", n + 1)).arg("n").arg(n).ignore();
        }
        pipe.cmd("ZADD").arg("zset").arg("+inf").arg("top").ignore();
        pipe.cmd("SET").arg("big").arg("x".repeat(600 * 1024)).ignore();
        pipe.cmd("SET").arg("short-lived").arg("v").arg("PX").arg(60_000).ignore();
        let _: () = pipe.query_async(&mut setup).await.unwrap();

        let manager = ConnectionManager::new();
        let id = connect(&manager, config(port, json!({})), PASSWORD).await.unwrap();

        let fields: HashSet<(String, String)> = read_all(&manager, &id, "hash").await.iter()
            .flat_map(|page| match &page.content {
                KeyContent::Hash { fields, length } => {
                    assert_eq!(*length, 250);
                    fields.iter().map(|(field, value)| (text(field), text(value))).collect::<Vec<_>>()
                }
                other => panic!("{server}: {other:?}"),
            })
            .collect();
        assert_eq!(fields, (0..250).map(|n| (format!("f{n}"), format!("v{n}"))).collect(), "{server}");

        let pages = read_all(&manager, &id, "list").await;
        assert_eq!(pages.len(), 2, "{server}");
        let mut items = Vec::new();
        for (page, expected_start) in pages.iter().zip([0, 200]) {
            match &page.content {
                KeyContent::List { start, items: page_items, length } => {
                    assert_eq!((*start, *length), (expected_start, 250), "{server}");
                    items.extend(page_items.iter().map(text));
                }
                other => panic!("{server}: {other:?}"),
            }
        }
        assert_eq!(items, (0..250).map(|n| format!("item{n}")).collect::<Vec<_>>(), "{server}");

        let members: HashSet<String> = read_all(&manager, &id, "set").await.iter()
            .flat_map(|page| match &page.content {
                KeyContent::Set { members, length } => {
                    assert_eq!(*length, 250);
                    members.iter().map(text).collect::<Vec<_>>()
                }
                other => panic!("{server}: {other:?}"),
            })
            .collect();
        assert_eq!(members, (0..250).map(|n| format!("m{n}")).collect(), "{server}");

        let ranked: Vec<(String, String)> = read_all(&manager, &id, "zset").await.iter()
            .flat_map(|page| match &page.content {
                KeyContent::Zset { members, length, .. } => {
                    assert_eq!(*length, 251);
                    members.iter().map(|(member, score)| (text(member), score.clone())).collect::<Vec<_>>()
                }
                other => panic!("{server}: {other:?}"),
            })
            .collect();
        let mut expected: Vec<(String, String)> = (0..250).map(|n| (format!("z{n}"), n.to_string())).collect();
        expected.push(("top".into(), "inf".into()));
        assert_eq!(ranked, expected, "{server}");

        let entries: Vec<StreamEntry> = read_all(&manager, &id, "stream").await.into_iter()
            .flat_map(|page| match page.content {
                KeyContent::Stream { entries, length } => {
                    assert_eq!(length, 250);
                    entries
                }
                other => panic!("{server}: {other:?}"),
            })
            .collect();
        assert_eq!(entries.iter().map(|entry| entry.id.clone()).collect::<Vec<_>>(), (1..=250).map(|n| format!("1-{n}")).collect::<Vec<_>>(), "{server}");
        assert_eq!(entries[7].fields, [(Bytes::Text("n".into()), Bytes::Text("7".into()))], "{server}");

        let big = read(&manager, &id, 6, Bytes::Text("big".into()), None).await;
        match big.content {
            KeyContent::String { value: Bytes::Text(value), length, truncated } => {
                assert_eq!((value.len(), length, truncated), (512 * 1024, 600 * 1024, true), "{server}");
            }
            other => panic!("{server}: {other:?}"),
        }
        assert_eq!(big.next, None, "{server}");

        let short_lived = read(&manager, &id, 6, Bytes::Text("short-lived".into()), None).await;
        assert!(short_lived.ttl_ms.is_some_and(|ttl| (1..=60_000).contains(&ttl)), "{server}: {short_lived:?}");
        assert!(matches!(short_lived.content, KeyContent::String { truncated: false, .. }), "{server}");

        let missing = read(&manager, &id, 6, Bytes::Text("missing".into()), None).await;
        assert_eq!(missing.content, KeyContent::Missing, "{server}");
        manager.disconnect(&id).await.unwrap();
    }
}

