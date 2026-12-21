//! Redis and Valkey against real servers. Needs the smoke Compose stack and SQLMATE_SMOKE=1.
//!
//! Tests run at the same time, so each one that writes has databases of its own: 0 and 3
//! `keyspace_counts_the_keys_of_each_database`, 5 `scanning_pages_through_matching_keys`, 6
//! `reading_pages_through_every_type`, 7 `binary_key_names_survive_the_round_trip`, 8
//! `every_change_applies_and_reads_back`, 9 `a_change_made_by_someone_else_is_refused_and_nothing_is_written`,
//! 10 `editing_a_string_keeps_its_time_to_live`, 11 `a_rename_never_overwrites_a_key`, 12
//! `deleting_three_keys`, 13 `creating_each_type_with_a_time_to_live`, 14
//! `deleting_a_list_item_removes_exactly_that_index`, 4 the console tests (1 only to switch to). No
//! test writes to database 15; database 2 is left for checks by hand.
use serde_json::{json, Value};
use sqlmate_db_lib::core::connection_manager::ConnectionManager;
use sqlmate_db_lib::core::query_engine::QueryEngine;
use sqlmate_db_lib::core::key_value::{
    Bytes, KeyAction, KeyChange, KeyChangeSet, KeyContent, KeyRead, NewValue, ReadRequest, ScanRequest, StreamEntry,
};
use sqlmate_db_lib::core::execution_policy::{ExecutionPolicy, Operation, SafetyMode};
use sqlmate_db_lib::core::redis_console::{self, Class, ConsoleRequest};
use sqlmate_db_lib::core::ssh_tunnel::inspect_host_key;
use sqlmate_db_lib::core::{redis_adapter, redis_changes};
use sqlmate_db_lib::core::ConnectionConfig;
use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};
use tokio::sync::Mutex;
use tokio_util::sync::CancellationToken;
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
        "ssh_host_fingerprint": inspect_host_key("127.0.0.1", SSH_PORT, None, std::path::Path::new("")).await.unwrap().key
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


fn b(text: &str) -> Bytes {
    Bytes::Text(text.into())
}

async fn change(manager: &ConnectionManager, id: &Uuid, db: u32, key: &str, kind: &str, changes: Vec<KeyChange>) -> anyhow::Result<()> {
    QueryEngine::apply_key_changes(manager, id, &KeyChangeSet { db, key: b(key), kind: kind.into(), changes, length: None }).await
}

/// The reply of one command, from a client of the test's own.
async fn ask<T: redis::FromRedisValue>(connection: &mut redis::aio::MultiplexedConnection, parts: &[&str]) -> T {
    let mut command = redis::cmd(parts[0]);
    for part in &parts[1..] {
        command.arg(*part);
    }
    command.query_async(connection).await.unwrap()
}

async fn sorted(connection: &mut redis::aio::MultiplexedConnection, parts: &[&str]) -> Vec<String> {
    let mut items: Vec<String> = ask(connection, parts).await;
    items.sort();
    items
}

#[tokio::test]
#[ignore = "requires the smoke Compose stack"]
async fn every_change_applies_and_reads_back() {
    use KeyChange::*;
    for (server, port) in SERVERS {
        let mut db = flushed(port, 8).await;
        for setup in [
            &["SET", "s", "old"][..],
            &["HSET", "h", "plan", "free", "a", "va", "gone", "x"],
            &["RPUSH", "l", "a", "b", "c", "d"],
            &["SADD", "st", "b", "c"],
            &["ZADD", "z", "2", "b", "5", "c", "9", "e"],
        ] {
            let _: () = ask(&mut db, setup).await;
        }
        let manager = ConnectionManager::new();
        let id = connect(&manager, config(port, json!({})), PASSWORD).await.unwrap();
        let apply = |key: &'static str, kind: &'static str, changes: Vec<KeyChange>| {
            let (manager, id) = (&manager, &id);
            async move { change(manager, id, 8, key, kind, changes).await.unwrap_or_else(|error| panic!("{server} {key}: {error}")) }
        };

        apply("s", "string", vec![SetString { expected: b("old"), value: b("new") }]).await;
        assert_eq!(ask::<String>(&mut db, &["GET", "s"]).await, "new", "{server}");

        apply("h", "hash", vec![
            HashSet { field: b("plan"), expected: Some(b("free")), value: b("pro") },
            HashSet { field: b("new"), expected: None, value: b("1") },
            HashRename { from: b("a"), to: b("b"), expected: b("va") },
            HashDelete { field: b("gone"), expected: b("x") },
        ]).await;
        assert_eq!(sorted(&mut db, &["HGETALL", "h"]).await, ["1", "b", "new", "plan", "pro", "va"], "{server}");
        assert_eq!(ask::<String>(&mut db, &["HGET", "h", "b"]).await, "va", "{server}");

        apply("l", "list", vec![
            ListPush { head: true, value: b("first") },
            ListSet { index: 0, expected: b("a"), value: b("A") },
            ListDelete { index: 3, expected: b("d") },
            ListPush { head: false, value: b("last") },
        ]).await;
        assert_eq!(ask::<Vec<String>>(&mut db, &["LRANGE", "l", "0", "-1"]).await, ["first", "A", "b", "c", "last"], "{server}");

        apply("st", "set", vec![SetAdd { member: b("a") }, SetRemove { member: b("b") }, SetReplace { from: b("c"), to: b("d") }]).await;
        assert_eq!(sorted(&mut db, &["SMEMBERS", "st"]).await, ["a", "d"], "{server}");

        apply("z", "zset", vec![
            ZsetAdd { member: b("a"), score: "1".into() },
            ZsetScore { member: b("b"), expected: "2".into(), score: "-inf".into() },
            ZsetReplace { from: b("c"), to: b("d"), score: "3.5".into() },
            ZsetRemove { member: b("e") },
        ]).await;
        assert_eq!(ask::<Vec<String>>(&mut db, &["ZRANGE", "z", "0", "-1", "WITHSCORES"]).await, ["b", "-inf", "a", "1", "d", "3.5"], "{server}");

        apply("h", "hash", vec![Expire { ttl_ms: Some(60_000) }]).await;
        assert!((1..=60_000).contains(&ask::<i64>(&mut db, &["PTTL", "h"]).await), "{server}");
        apply("h", "hash", vec![Expire { ttl_ms: None }]).await;
        assert_eq!(ask::<i64>(&mut db, &["PTTL", "h"]).await, -1, "{server}");
        manager.disconnect(&id).await.unwrap();
    }
}

/// What the interface loaded, what someone else did next, and the changes made from the old view.
struct Stale {
    case: &'static str,
    kind: &'static str,
    loaded: Vec<&'static [&'static str]>,
    meanwhile: Vec<&'static [&'static str]>,
    changes: Vec<KeyChange>,
}

#[tokio::test]
#[ignore = "requires the smoke Compose stack"]
async fn a_change_made_by_someone_else_is_refused_and_nothing_is_written() {
    use KeyChange::*;
    for (server, port) in SERVERS {
        let mut db = flushed(port, 9).await;
        let manager = ConnectionManager::new();
        let id = connect(&manager, config(port, json!({})), PASSWORD).await.unwrap();
        let cases = vec![
            Stale { case: "string value", kind: "string", loaded: vec![&["SET", "s", "v1"]], meanwhile: vec![&["SET", "s", "v2"]],
                changes: vec![Expire { ttl_ms: Some(5000) }, SetString { expected: b("v1"), value: b("mine") }] },
            Stale { case: "hash field", kind: "hash", loaded: vec![&["HSET", "h", "f", "v1", "g", "g1"]], meanwhile: vec![&["HSET", "h", "f", "v2"]],
                changes: vec![HashSet { field: b("g"), expected: Some(b("g1")), value: b("G") }, HashSet { field: b("f"), expected: Some(b("v1")), value: b("mine") }] },
            Stale { case: "list index", kind: "list", loaded: vec![&["RPUSH", "l", "a", "b"]], meanwhile: vec![&["LSET", "l", "1", "B"]],
                changes: vec![ListSet { index: 0, expected: b("a"), value: b("A") }, ListSet { index: 1, expected: b("b"), value: b("mine") }] },
            Stale { case: "set member", kind: "set", loaded: vec![&["SADD", "st", "m", "n"]], meanwhile: vec![&["SREM", "st", "m"]],
                changes: vec![SetAdd { member: b("o") }, SetReplace { from: b("m"), to: b("mine") }] },
            Stale { case: "zset score", kind: "zset", loaded: vec![&["ZADD", "z", "1", "m"]], meanwhile: vec![&["ZADD", "z", "2", "m"]],
                changes: vec![ZsetAdd { member: b("n"), score: "5".into() }, ZsetScore { member: b("m"), expected: "1".into(), score: "3".into() }] },
            Stale { case: "key type", kind: "string", loaded: vec![&["SET", "t", "x"]], meanwhile: vec![&["DEL", "t"], &["RPUSH", "t", "a"]],
                changes: vec![SetString { expected: b("x"), value: b("mine") }] },
        ];
        for Stale { case, kind, loaded, meanwhile, changes } in cases {
            for command in loaded.iter().chain(&meanwhile) {
                let _: () = ask(&mut db, command).await;
            }
            let key = loaded[0][1];
            let snapshot = dump(&mut db, key).await;
            let error = change(&manager, &id, 9, key, kind, changes).await.unwrap_err().to_string();
            assert!(error.contains("changed since you loaded it"), "{server} {case}: {error}");
            assert_eq!(dump(&mut db, key).await, snapshot, "{server} {case}: something was written");
            assert_eq!(ask::<i64>(&mut db, &["PTTL", key]).await, -1, "{server} {case}");
        }
        manager.disconnect(&id).await.unwrap();

        // A write that lands after the checks passed is caught by `WATCH` when `EXEC` runs.
        let _: () = ask(&mut db, &["SET", "w", "v1"]).await;
        let session = redis_adapter::connect(&config(port, json!({})), Some(PASSWORD), port).await.unwrap();
        let set = KeyChangeSet { db: 9, key: b("w"), kind: "string".into(), changes: vec![SetString { expected: b("v1"), value: b("mine") }], length: None };
        let planned = redis_changes::plan_changes(&set).unwrap();
        let mut intruder = direct(port, 9).await;
        let error = session
            .apply(9, &planned, async move {
                let _: () = ask(&mut intruder, &["SET", "w", "theirs"]).await;
            })
            .await
            .unwrap_err()
            .to_string();
        assert!(error.contains("changed since you loaded it"), "{server}: {error}");
        assert_eq!(ask::<String>(&mut db, &["GET", "w"]).await, "theirs", "{server}");
        // The writer is usable again after an aborted transaction.
        let planned = redis_changes::plan_changes(&KeyChangeSet { changes: vec![SetString { expected: b("theirs"), value: b("mine") }], ..set }).unwrap();
        session.apply(9, &planned, async {}).await.unwrap();
        assert_eq!(ask::<String>(&mut db, &["GET", "w"]).await, "mine", "{server}");
    }
}

/// A key's whole value, to tell whether anything changed.
async fn dump(connection: &mut redis::aio::MultiplexedConnection, key: &str) -> Option<Vec<u8>> {
    redis::cmd("DUMP").arg(key).query_async(connection).await.unwrap()
}

#[tokio::test]
#[ignore = "requires the smoke Compose stack"]
async fn editing_a_string_keeps_its_time_to_live() {
    for (server, port) in SERVERS {
        let mut db = flushed(port, 10).await;
        let _: () = ask(&mut db, &["SET", "k", "v", "PX", "60000"]).await;
        let manager = ConnectionManager::new();
        let id = connect(&manager, config(port, json!({})), PASSWORD).await.unwrap();
        change(&manager, &id, 10, "k", "string", vec![KeyChange::SetString { expected: b("v"), value: b("w") }]).await.unwrap();
        assert_eq!(ask::<String>(&mut db, &["GET", "k"]).await, "w", "{server}");
        assert!((1..=60_000).contains(&ask::<i64>(&mut db, &["PTTL", "k"]).await), "{server}");
        manager.disconnect(&id).await.unwrap();
    }
}

#[tokio::test]
#[ignore = "requires the smoke Compose stack"]
async fn a_rename_never_overwrites_a_key() {
    for (server, port) in SERVERS {
        let mut db = flushed(port, 11).await;
        let _: () = ask(&mut db, &["MSET", "a", "1", "b", "2"]).await;
        let manager = ConnectionManager::new();
        let id = connect(&manager, config(port, json!({})), PASSWORD).await.unwrap();
        let rename = |from: &str, to: &str| KeyAction::Rename { db: 11, from: b(from), to: b(to) };
        let error = QueryEngine::apply_key_action(&manager, &id, &rename("a", "b")).await.unwrap_err().to_string();
        assert!(error.contains("A key named b already exists"), "{server}: {error}");
        assert_eq!(ask::<Vec<String>>(&mut db, &["MGET", "a", "b"]).await, ["1", "2"], "{server}");
        QueryEngine::apply_key_action(&manager, &id, &rename("a", "c")).await.unwrap();
        assert_eq!(ask::<Vec<Option<String>>>(&mut db, &["MGET", "a", "c"]).await, [None, Some("1".into())], "{server}");
        let error = QueryEngine::apply_key_action(&manager, &id, &rename("a", "d")).await.unwrap_err().to_string();
        assert!(error.contains("a no longer exists"), "{server}: {error}");
        manager.disconnect(&id).await.unwrap();
    }
}

#[tokio::test]
#[ignore = "requires the smoke Compose stack"]
async fn deleting_three_keys() {
    for (server, port) in SERVERS {
        let mut db = flushed(port, 12).await;
        let _: () = ask(&mut db, &["MSET", "a", "1", "b", "2", "c", "3", "d", "4"]).await;
        let manager = ConnectionManager::new();
        let id = connect(&manager, config(port, json!({})), PASSWORD).await.unwrap();
        let delete = KeyAction::Delete { db: 12, keys: vec![b("a"), b("b"), b("c")] };
        QueryEngine::apply_key_action(&manager, &id, &delete).await.unwrap();
        assert_eq!(ask::<Vec<String>>(&mut db, &["KEYS", "*"]).await, ["d"], "{server}");
        manager.disconnect(&id).await.unwrap();
    }
}

#[tokio::test]
#[ignore = "requires the smoke Compose stack"]
async fn creating_each_type_with_a_time_to_live() {
    for (server, port) in SERVERS {
        let mut db = flushed(port, 13).await;
        let manager = ConnectionManager::new();
        let id = connect(&manager, config(port, json!({})), PASSWORD).await.unwrap();
        let values = [
            ("s", NewValue::String { value: b("v") }),
            ("h", NewValue::Hash { fields: vec![(b("f"), b("1")), (b("g"), b("2"))] }),
            ("l", NewValue::List { items: vec![b("a"), b("b")] }),
            ("st", NewValue::Set { members: vec![b("a"), b("b")] }),
            ("z", NewValue::Zset { members: vec![(b("a"), "1".into()), (b("b"), "inf".into())] }),
        ];
        for (key, value) in values {
            let ttl_ms = (key == "s").then_some(60_000);
            QueryEngine::apply_key_action(&manager, &id, &KeyAction::Create { db: 13, key: b(key), value, ttl_ms })
                .await
                .unwrap_or_else(|error| panic!("{server} {key}: {error}"));
        }
        assert_eq!(ask::<String>(&mut db, &["GET", "s"]).await, "v", "{server}");
        assert!((1..=60_000).contains(&ask::<i64>(&mut db, &["PTTL", "s"]).await), "{server}");
        assert_eq!(ask::<i64>(&mut db, &["PTTL", "h"]).await, -1, "{server}");
        assert_eq!(sorted(&mut db, &["HGETALL", "h"]).await, ["1", "2", "f", "g"], "{server}");
        assert_eq!(ask::<Vec<String>>(&mut db, &["LRANGE", "l", "0", "-1"]).await, ["a", "b"], "{server}");
        assert_eq!(sorted(&mut db, &["SMEMBERS", "st"]).await, ["a", "b"], "{server}");
        assert_eq!(ask::<Vec<String>>(&mut db, &["ZRANGE", "z", "0", "-1", "WITHSCORES"]).await, ["a", "1", "b", "inf"], "{server}");

        let again = KeyAction::Create { db: 13, key: b("h"), value: NewValue::String { value: b("x") }, ttl_ms: None };
        let error = QueryEngine::apply_key_action(&manager, &id, &again).await.unwrap_err().to_string();
        assert!(error.contains("A key named h already exists"), "{server}: {error}");
        assert_eq!(ask::<String>(&mut db, &["TYPE", "h"]).await, "hash", "{server}");
        manager.disconnect(&id).await.unwrap();
    }
}

#[tokio::test]
#[ignore = "requires the smoke Compose stack"]
async fn deleting_a_list_item_removes_exactly_that_index() {
    use KeyChange::*;
    for (server, port) in SERVERS {
        let mut db = flushed(port, 14).await;
        let _: () = ask(&mut db, &["RPUSH", "l", "a", "b", "a", "c", "a"]).await;
        let manager = ConnectionManager::new();
        let id = connect(&manager, config(port, json!({})), PASSWORD).await.unwrap();
        change(&manager, &id, 14, "l", "list", vec![ListDelete { index: 2, expected: b("a") }]).await.unwrap();
        assert_eq!(ask::<Vec<String>>(&mut db, &["LRANGE", "l", "0", "-1"]).await, ["a", "b", "c", "a"], "{server}");
        change(&manager, &id, 14, "l", "list", vec![ListDelete { index: 0, expected: b("a") }, ListDelete { index: 3, expected: b("a") }])
            .await
            .unwrap();
        assert_eq!(ask::<Vec<String>>(&mut db, &["LRANGE", "l", "0", "-1"]).await, ["b", "c"], "{server}");
        manager.disconnect(&id).await.unwrap();
    }
}

/// The names the console fixtures record (`tests/fixtures/redis-command-info-*.json`).
const COMMAND_INFO_NAMES: [&str; 15] =
    ["get", "set", "eval", "eval_ro", "config", "keys", "ping", "info", "select", "multi", "client", "xread", "blpop", "command", "nosuchcommand"];

/// The tags `redis_console`'s tests decode.
fn fixture_json(value: &redis::Value) -> Value {
    match value {
        redis::Value::Nil => Value::Null,
        redis::Value::Int(number) => json!({ "int": number }),
        redis::Value::BulkString(bytes) => json!({ "bulk": String::from_utf8(bytes.clone()).unwrap() }),
        redis::Value::SimpleString(text) => json!({ "simple": text }),
        redis::Value::Array(items) => Value::Array(items.iter().map(fixture_json).collect()),
        redis::Value::Set(items) => json!({ "set": items.iter().map(fixture_json).collect::<Vec<_>>() }),
        redis::Value::Map(pairs) => json!({ "map": pairs.iter().map(|(key, value)| json!([fixture_json(key), fixture_json(value)])).collect::<Vec<_>>() }),
        other => panic!("COMMAND INFO gave {other:?}"),
    }
}

/// Classes on the live servers, Valkey included. `SQLMATE_RECORD_FIXTURES=1` writes the Redis 7.2 and 6.2
/// replies to the fixtures the unit tests read.
#[tokio::test]
#[ignore = "requires the smoke Compose stack"]
async fn console_classes_match_each_server() {
    let mut replies = Vec::new();
    for (server, port) in SERVERS {
        let mut connection = direct(port, 0).await;
        let reply: redis::Value = redis::cmd("COMMAND").arg("INFO").arg(&COMMAND_INFO_NAMES[..]).query_async(&mut connection).await.unwrap();
        let version = match port {
            16379 => Some("7.2"),
            16380 => Some("6.2"),
            _ => None,
        };
        if let (Some(version), Ok("1")) = (version, std::env::var("SQLMATE_RECORD_FIXTURES").as_deref()) {
            let path = format!("{}/tests/fixtures/redis-command-info-{version}.json", env!("CARGO_MANIFEST_DIR"));
            std::fs::write(path, serde_json::to_string_pretty(&fixture_json(&reply)).unwrap() + "\n").unwrap();
        }
        replies.push((server, reply));
    }
    for (server, reply) in replies {
        let info = redis_console::parse_command_info(&reply);
        let class = |line: &str| {
            let args = redis_console::parse_line(line).unwrap();
            redis_console::classify(&args, info.get(&String::from_utf8_lossy(&args[0]).to_lowercase()))
        };
        let read = Class::Read { warning: None };
        for (line, expected) in [
            ("GET a", read.clone()),
            ("SET a 1", Class::Write),
            ("EVAL x 0", Class::Write),
            ("CONFIG GET maxmemory", Class::Write),
            ("CLIENT LIST", Class::Write),
            ("XREAD STREAMS s 0", read.clone()),
            ("BLPOP l 0", Class::Write),
            ("PING", read.clone()),
            ("NOSUCHCOMMAND", Class::Write),
        ] {
            assert_eq!(class(line), expected, "{server}: {line}");
        }
        assert!(matches!(class("KEYS *"), Class::Read { warning: Some(_) }), "{server}");
        assert!(matches!(class("SELECT 1"), Class::Refused(_)), "{server}");
    }
}

/// One console tab on a connection, run the way the `redis_run_command` command runs it.
struct Console {
    manager: ConnectionManager,
    policy: ExecutionPolicy,
    active: Mutex<HashMap<Uuid, CancellationToken>>,
    id: Uuid,
    tab: Uuid,
}

const CONSOLE_DB: u32 = 4;

impl Console {
    async fn open(port: u16, extra: Value) -> Self {
        let manager = ConnectionManager::new();
        let id = connect(&manager, config(port, extra), PASSWORD).await.unwrap();
        Console { manager, policy: ExecutionPolicy::default(), active: Mutex::new(HashMap::new()), id, tab: Uuid::new_v4() }
    }

    fn request(&self, db: u32, line: &str) -> ConsoleRequest {
        ConsoleRequest { session_id: self.tab, query_id: Uuid::new_v4(), db, line: line.into() }
    }

    async fn send(&self, request: &ConsoleRequest, token: Option<Uuid>) -> Result<String, String> {
        QueryEngine::run_redis_command(&self.manager, &self.policy, &self.active, self.id, request, "", token).await.map(|reply| reply.text)
    }

    async fn run(&self, line: &str) -> Result<String, String> {
        self.send(&self.request(CONSOLE_DB, line), None).await
    }

    async fn approved(&self, approved: &str, line: &str) -> Result<String, String> {
        let operation = Operation::RedisCommand(json!({ "db": CONSOLE_DB, "line": approved }));
        let token = self.policy.prepare(SafetyMode::Alert, self.id, "", operation).await.unwrap();
        self.send(&self.request(CONSOLE_DB, line), Some(token)).await
    }

    async fn mode(&self, mode: SafetyMode) {
        self.manager.set_safety_mode(&self.id, mode).await.unwrap();
    }
}

#[tokio::test]
#[ignore = "requires the smoke Compose stack"]
async fn console_reads_run_in_every_mode_and_writes_follow_the_safety_mode() {
    for (server, port) in SERVERS {
        let _ = flushed(port, CONSOLE_DB).await;
        let console = Console::open(port, json!({})).await;
        assert_eq!(console.run("SET console:a 1").await.as_deref(), Ok("OK"), "{server}");
        assert_eq!(console.run("GET console:a").await.as_deref(), Ok("\"1\""), "{server}");
        assert_eq!(console.run("SELECT 1").await, Err("Pick the database in the sidebar. SELECT is not available in the console.".into()), "{server}");
        assert_eq!(console.run("MULTI").await, Err("Transactions are not available in the console yet.".into()), "{server}");
        assert!(console.run("SET k \"open").await.unwrap_err().contains("Unclosed quote"), "{server}");

        console.mode(SafetyMode::Safe).await;
        assert_eq!(console.run("GET console:a").await.as_deref(), Ok("\"1\""), "{server}");
        assert!(console.run("SET console:a 2").await.unwrap_err().contains("Read-only"), "{server}");
        assert!(console.run(r#"EVAL "return 1" 0"#).await.is_err(), "{server}");

        console.mode(SafetyMode::Alert).await;
        assert_eq!(console.run("GET console:a").await.as_deref(), Ok("\"1\""), "{server}: reads need no approval");
        assert!(console.run("SET console:a 3").await.unwrap_err().contains("not confirmed"), "{server}");
        assert!(console.approved("SET console:a 4", "SET console:a 3").await.unwrap_err().contains("does not match"), "{server}");
        assert_eq!(console.approved("SET console:a 3", "SET console:a 3").await.as_deref(), Ok("OK"), "{server}");
        assert!(console.run(r#"EVAL "return 1" 0"#).await.is_err(), "{server}");
        assert_eq!(console.approved(r#"EVAL "return 1" 0"#, r#"EVAL "return 1" 0"#).await.as_deref(), Ok("(integer) 1"), "{server}");
        console.mode(SafetyMode::Silent).await;
        assert_eq!(console.run("GET console:a").await.as_deref(), Ok("\"3\""), "{server}");
        console.manager.disconnect(&console.id).await.unwrap();
    }
}

#[tokio::test]
#[ignore = "requires the smoke Compose stack"]
async fn console_shows_server_errors_and_replies_like_redis_cli() {
    for (server, port) in SERVERS {
        let console = Console::open(port, json!({})).await;
        let _ = console.run("DEL console:h console:l").await.unwrap();
        assert_eq!(console.run("HSET console:h f v").await.as_deref(), Ok("(integer) 1"), "{server}");
        assert_eq!(console.run("GET console:h").await.as_deref(), Ok("(error) WRONGTYPE Operation against a key holding the wrong kind of value"), "{server}");
        assert!(console.run("NOSUCHCOMMAND x").await.unwrap().starts_with("(error) ERR unknown command"), "{server}");
        assert_eq!(console.run("RPUSH console:l a b").await.as_deref(), Ok("(integer) 2"), "{server}");
        assert_eq!(console.run("LRANGE console:l 0 -1").await.as_deref(), Ok("1) \"a\"\n2) \"b\""), "{server}");
        assert_eq!(console.run("LRANGE console:none 0 -1").await.as_deref(), Ok("(empty array)"), "{server}");
        assert_eq!(console.run("GET console:none").await.as_deref(), Ok("(nil)"), "{server}");
        assert!(console.run("INFO server").await.unwrap().starts_with("# Server\n"), "{server}: INFO prints as it is");
        console.manager.disconnect(&console.id).await.unwrap();
    }
    // This user may read, but not write.
    let console = Console::open(16379, json!({ "username": "limited" })).await;
    assert_eq!(console.run("GET console:a").await.as_deref().map(|text| text.starts_with("(error)")), Ok(false));
    let denied = console.run("SET console:a 1").await.unwrap();
    assert!(denied.starts_with("(error) NOPERM"), "{denied}");
}

#[tokio::test]
#[ignore = "requires the smoke Compose stack"]
async fn console_classes_and_command_names_come_from_the_server() {
    for (server, port) in SERVERS {
        let console = Console::open(port, json!({})).await;
        let class = |line: &'static str| QueryEngine::classify_redis_command(&console.manager, &console.id, line);
        assert_eq!(class("GET a").await.unwrap().class, "read", "{server}");
        assert_eq!(class("set a 1").await.unwrap().class, "write", "{server}");
        let keys = class("KEYS *").await.unwrap();
        assert_eq!((keys.class, keys.warning.is_some()), ("read", true), "{server}");
        let select = class("SELECT 1").await.unwrap();
        assert_eq!((select.class, select.reason.is_some()), ("refused", true), "{server}");
        assert!(class("GET 'a").await.is_err(), "{server}");
        let docs = QueryEngine::redis_command_docs(&console.manager, &console.id).await.unwrap();
        let get = docs.iter().find(|doc| doc.name == "get").unwrap_or_else(|| panic!("{server}: no GET in {docs:?}"));
        // COMMAND DOCS came with Redis 7.0; before it only the names are known.
        assert_eq!(get.summary.is_empty(), port == 16380, "{server}: {get:?}");
        assert!(docs.len() > 100, "{server}: {}", docs.len());
        console.manager.disconnect(&console.id).await.unwrap();
    }
}

async fn client_listed(port: u16, client: &str) -> bool {
    let mut direct = direct(port, 0).await;
    let list: String = redis::cmd("CLIENT").arg("LIST").arg("ID").arg(client).query_async(&mut direct).await.unwrap();
    !list.trim().is_empty()
}

/// Waits a little for the server to see a closed connection go.
async fn gone(port: u16, client: &str) -> bool {
    for _ in 0..20 {
        if !client_listed(port, client).await {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    false
}

fn integer(text: &str) -> String {
    text.strip_prefix("(integer) ").unwrap_or_else(|| panic!("not an integer: {text}")).to_string()
}

#[tokio::test]
#[ignore = "requires the smoke Compose stack"]
async fn a_blocking_command_is_cancelled_and_the_tab_runs_again() {
    for (server, port) in SERVERS {
        let console = Console::open(port, json!({})).await;
        let client = integer(&console.run("CLIENT ID").await.unwrap());
        let request = console.request(CONSOLE_DB, "BLPOP console:never 0");
        let cancel = async {
            tokio::time::sleep(Duration::from_millis(300)).await;
            // What `cancel_query` does.
            let token = console.active.lock().await.remove(&request.query_id).expect("the query is registered while it runs");
            token.cancel();
            Instant::now()
        };
        let (result, cancelled_at) = tokio::join!(console.send(&request, None), cancel);
        assert!(cancelled_at.elapsed() < Duration::from_secs(1), "{server}");
        assert_eq!(result, Err("Cancelled".into()), "{server}");
        assert!(gone(port, &client).await, "{server}: the blocked connection is closed");
        assert_eq!(console.run("PING").await.as_deref(), Ok("PONG"), "{server}");
        assert!(console.active.lock().await.is_empty(), "{server}");
        console.manager.disconnect(&console.id).await.unwrap();
    }
}

#[tokio::test]
#[ignore = "requires the smoke Compose stack"]
async fn each_console_tab_has_a_connection_that_closes_with_the_tab() {
    for (server, port) in SERVERS {
        let console = Console::open(port, json!({})).await;
        let first = integer(&console.run("CLIENT ID").await.unwrap());
        assert_eq!(integer(&console.run("CLIENT ID").await.unwrap()), first, "{server}: the tab keeps its connection");
        // Another database for the same tab replaces the connection.
        let other = integer(&console.send(&console.request(1, "CLIENT ID"), None).await.unwrap());
        assert_ne!(other, first, "{server}");
        assert!(gone(port, &first).await, "{server}");
        assert!(client_listed(port, &other).await, "{server}");
        console.manager.close_tab_session(&console.id, &console.tab).await;
        assert!(gone(port, &other).await, "{server}: closing the tab closes its connection");
        console.manager.disconnect(&console.id).await.unwrap();
    }
}

#[tokio::test]
#[ignore = "requires the smoke Compose stack"]
async fn closing_a_tab_ends_its_running_command() {
    for (server, port) in SERVERS {
        let console = Console::open(port, json!({})).await;
        let client = integer(&console.run("CLIENT ID").await.unwrap());
        let request = console.request(CONSOLE_DB, "BLPOP console:never 0");
        let close = async {
            tokio::time::sleep(Duration::from_millis(300)).await;
            console.manager.close_tab_session(&console.id, &console.tab).await;
            Instant::now()
        };
        let joined = tokio::time::timeout(Duration::from_secs(3), async { tokio::join!(console.send(&request, None), close) }).await;
        let (result, closed_at) = joined.unwrap_or_else(|_| panic!("{server}: the command kept running after its tab closed"));
        assert!(closed_at.elapsed() < Duration::from_secs(1), "{server}");
        assert_eq!(result, Err("Cancelled".into()), "{server}");
        assert!(gone(port, &client).await, "{server}");
        assert!(console.active.lock().await.is_empty(), "{server}");
        console.manager.disconnect(&console.id).await.unwrap();
    }
}

/// Runs `line` in the console while `meanwhile` runs, then lets the command finish with `finish`.
async fn waiting(console: &Console, line: &str, meanwhile: impl std::future::Future<Output = ()>, finish: &[&str]) -> Result<String, String> {
    let request = console.request(CONSOLE_DB, line);
    let other = async {
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert!(console.active.lock().await.contains_key(&request.query_id), "the command is waiting");
        meanwhile.await;
        let mut direct = direct(console_port(console).await, CONSOLE_DB).await;
        let _: redis::Value = redis::cmd(finish[0]).arg(&finish[1..]).query_async(&mut direct).await.unwrap();
    };
    let joined = tokio::time::timeout(Duration::from_secs(5), async { tokio::join!(console.send(&request, None), other) }).await;
    joined.expect("the command finished").0
}

async fn console_port(console: &Console) -> u16 {
    console.manager.get_config(&console.id).await.unwrap().port.unwrap()
}

#[tokio::test]
#[ignore = "requires the smoke Compose stack"]
async fn a_waiting_console_command_does_not_hold_up_the_connection() {
    for (server, port) in SERVERS {
        let _ = flushed(port, CONSOLE_DB).await;
        let console = Console::open(port, json!({})).await;
        let quick = |started: Instant| assert!(started.elapsed() < Duration::from_secs(1), "{server}: took {:?}", started.elapsed());
        // A blocking write: switching the sidebar's database and asking for confirmation from now on.
        let switch = async {
            let started = Instant::now();
            console.manager.switch_database(&console.id, "3").await.unwrap();
            console.mode(SafetyMode::Alert).await;
            quick(started);
        };
        let popped = waiting(&console, "BLPOP console:wait 0", switch, &["RPUSH", "console:wait", "x"]).await;
        assert_eq!(popped.as_deref(), Ok("1) \"console:wait\"\n2) \"x\""), "{server}: the console kept its command and its database");
        // A blocking read, in Alert, needs no approval and does not stop a mode change either.
        let relax = async {
            let started = Instant::now();
            console.mode(SafetyMode::Silent).await;
            quick(started);
        };
        let read = waiting(&console, "XREAD BLOCK 0 STREAMS console:s $", relax, &["XADD", "console:s", "*", "f", "v"]).await;
        assert!(read.as_ref().is_ok_and(|text| text.starts_with("1) 1) \"console:s\"")), "{server}: {read:?}");
        console.manager.disconnect(&console.id).await.unwrap();
    }
}

#[tokio::test]
#[ignore = "requires the smoke Compose stack"]
async fn a_username_without_a_password_signs_in_as_that_user() {
    // Without a password the client used to skip AUTH, which leaves the connection signed in as
    // `default` on a server without requirepass. Now it asks for that user, so this user's
    // password is checked.
    let manager = ConnectionManager::new();
    let error = connect(&manager, config(16379, json!({ "username": "limited" })), "").await.unwrap_err().to_string();
    assert!(error.contains("WRONGPASS"), "{error}");
}
