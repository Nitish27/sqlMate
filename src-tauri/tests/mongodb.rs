//! MongoDB against real servers. Needs the smoke Compose stack and SQLMATE_SMOKE=1.
//!
//! Servers, each the only member of replica set `rs0`, user `sqlmate` / `sqlmate-smoke-only`
//! (root): MongoDB 4.4 on 27044, 7.0 on 27070, 8.0 on 27080, 9.0 on 27090, and 9.0 with TLS only
//! on 27091 (CA and client certificate in `smoke/mongo-tls`, X.509 user
//! `CN=sqlmate-x509,OU=smoke,O=SQLMate Client`). Tests run at the same time, so each one that
//! writes uses a database of its own, named `sqlmate_<test>`.
use futures::TryStreamExt;
use mongodb::bson::oid::ObjectId;
use mongodb::bson::{doc, Bson, DateTime, Document, RawDocumentBuf};
use mongodb::options::{ClientOptions, Socks5Proxy, Tls, TlsOptions};
use mongodb::Client;
use rustls::crypto::CryptoProvider;
use serde_json::{json, Value};
use sqlmate_db_lib::core::connection_manager::ConnectionManager;
use sqlmate_db_lib::core::document::{
    ApplyReport, CollectionAction, CollectionKind, CountRequest, DocChangeSet, EditStatus, ExportFormat, ExportRequest, FindRequest, Packed, Topology,
};
use sqlmate_db_lib::core::execution_policy::{ExecutionPolicy, Operation, SafetyMode};
use sqlmate_db_lib::core::mongo_adapter;
use sqlmate_db_lib::core::mongo_console::ConsoleRequest;
use sqlmate_db_lib::core::mongo_query;
use sqlmate_db_lib::core::query_engine::QueryEngine;
use sqlmate_db_lib::core::socks_bridge::{self, SocksBridge};
use sqlmate_db_lib::core::ssh_tunnel::{inspect_host_key, SshSession};
use sqlmate_db_lib::core::ConnectionConfig;
use std::collections::HashMap;
use std::time::Duration;
use tokio::sync::Mutex;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

const PASSWORD: &str = "sqlmate-smoke-only";
const SERVERS: [(&str, u16); 4] =
    [("MongoDB 4.4", 27044), ("MongoDB 7.0", 27070), ("MongoDB 8.0", 27080), ("MongoDB 9.0", 27090)];
const TLS_PORT: u16 = 27091;
const CA: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../smoke/mongo-tls/ca.crt");
const CLIENT_PEM: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../smoke/mongo-tls/client.pem");

/// A saved connection as the form sends it: user `sqlmate` with a password, replica set `rs0`.
fn config(port: u16, extra: Value) -> ConnectionConfig {
    assert_eq!(std::env::var("SQLMATE_SMOKE").as_deref(), Ok("1"));
    // The system-roots file goes under target/ instead of a new temporary folder each run.
    mongo_adapter::set_cache_folder(env!("CARGO_TARGET_TMPDIR").into());
    let mut config = json!({
        "id": Uuid::new_v4(), "name": "mongo", "db_type": "MongoDb",
        "host": "127.0.0.1", "port": port, "username": "sqlmate", "database": null,
        "ssl_enabled": false, "ssh_enabled": false, "safety_mode": "Silent",
        "mongo": { "auth": "password", "options": "replicaSet=rs0" }
    });
    config.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
    serde_json::from_value(config).unwrap()
}

async fn connect(manager: &ConnectionManager, config: ConnectionConfig, password: &str) -> anyhow::Result<Uuid> {
    let id = config.id;
    manager.connect(config, Some(password.into())).await?;
    Ok(id)
}

/// Fails fast where a test expects no server to answer.
const QUICK: &str = "replicaSet=rs0&serverSelectionTimeoutMS=3000";

async fn client(uri: &str, tls: Option<TlsOptions>) -> Client {
    assert_eq!(std::env::var("SQLMATE_SMOKE").as_deref(), Ok("1"));
    let mut options = ClientOptions::parse(uri).await.unwrap();
    options.server_selection_timeout = Some(Duration::from_secs(10));
    options.tls = tls.map(Tls::Enabled);
    Client::with_options(options).unwrap()
}

#[tokio::test]
#[ignore = "requires the smoke Compose stack"]
async fn every_server_answers_with_the_smoke_user() {
    for (name, port) in SERVERS {
        let uri = format!("mongodb://sqlmate:{PASSWORD}@127.0.0.1:{port}/?replicaSet=rs0");
        let reply = client(&uri, None).await.database("admin").run_command(doc! { "ping": 1 }).await;
        assert!(reply.is_ok(), "{name}: {reply:?}");
    }
}

/// The key exchange groups a provider offers. aws-lc-rs offers a post-quantum group that ring
/// lacks, so the lists tell the two apart (their cipher suites are the same).
fn key_exchange(provider: &CryptoProvider) -> Vec<String> {
    provider.kx_groups.iter().map(|group| format!("{:?}", group.name())).collect()
}

#[tokio::test]
#[ignore = "requires the smoke Compose stack"]
async fn ring_stays_the_default_after_a_tls_connection() {
    sqlmate_db_lib::install_crypto_provider();
    let tls = TlsOptions::builder().ca_file_path(std::path::PathBuf::from(CA)).build();
    let uri = format!("mongodb://sqlmate:{PASSWORD}@127.0.0.1:{TLS_PORT}/?replicaSet=rs0");
    let reply = client(&uri, Some(tls)).await.database("admin").run_command(doc! { "ping": 1 }).await;
    assert!(reply.is_ok(), "{reply:?}");

    #[allow(deprecated)] // ring is deprecated in rustls 0.23.48; see install_crypto_provider
    let ring = rustls::crypto::ring::default_provider();
    let aws_lc = rustls::crypto::aws_lc_rs::default_provider();
    assert_ne!(key_exchange(&ring), key_exchange(&aws_lc), "the check could not tell the providers apart");
    let default = CryptoProvider::get_default().expect("a process default provider");
    assert_eq!(key_exchange(default), key_exchange(&ring));
}

#[tokio::test]
#[ignore = "requires the smoke Compose stack"]
async fn connects_with_each_password_mechanism_and_reports_the_server() {
    let manager = ConnectionManager::new();
    for ((name, port), major) in SERVERS.into_iter().zip(["4.4.", "7.0.", "8.0.", "9.0."]) {
        for mechanism in [Value::Null, json!("SCRAM-SHA-256"), json!("SCRAM-SHA-1")] {
            let settings = json!({ "mongo": { "auth": "password", "mechanism": mechanism, "options": "replicaSet=rs0" } });
            let id = connect(&manager, config(port, settings), PASSWORD).await.unwrap_or_else(|error| panic!("{name} {mechanism}: {error}"));
            let driver = manager.document_driver(&id).await.unwrap();
            let server = driver.server();
            assert!(server.version.starts_with(major), "{name}: {server:?}");
            assert_eq!(server.topology, Topology::ReplicaSet { name: "rs0".into() }, "{name}");
            assert!(server.wire_max >= 9, "{name}: {server:?}");
            let databases = manager.driver(&id).await.unwrap().databases().await.unwrap();
            assert!(databases.iter().any(|database| database == "admin"), "{name}: {databases:?}");
            manager.disconnect(&id).await.unwrap();
        }
    }
}

#[tokio::test]
#[ignore = "requires the smoke Compose stack"]
async fn a_wrong_password_names_what_was_tried_and_not_the_password() {
    let manager = ConnectionManager::new();
    let error = connect(&manager, config(27090, json!({})), "not-the-password").await.unwrap_err().to_string();
    assert!(error.starts_with("Sign-in failed (automatic, auth database admin): "), "{error}");
    assert!(error.contains("Authentication failed"), "{error}");
    assert!(!error.contains("not-the-password"), "{error}");

    let reports = json!({ "mongo": { "auth": "password", "mechanism": "SCRAM-SHA-1", "authDatabase": "reports", "options": "replicaSet=rs0" } });
    let error = connect(&manager, config(27090, reports), PASSWORD).await.unwrap_err().to_string();
    assert!(error.starts_with("Sign-in failed (SCRAM-SHA-1, auth database reports): "), "{error}");
}

#[tokio::test]
#[ignore = "requires the smoke Compose stack"]
async fn tls_checks_the_server_with_the_ca_file_and_signs_in_with_x509() {
    let manager = ConnectionManager::new();
    let password = connect(&manager, config(TLS_PORT, json!({ "ssl_enabled": true, "ssl_ca_path": CA })), PASSWORD).await.unwrap();
    assert_eq!(manager.document_driver(&password).await.unwrap().server().topology, Topology::ReplicaSet { name: "rs0".into() });

    let x509 = json!({
        "username": null, "ssl_enabled": true, "ssl_ca_path": CA, "ssl_cert_path": CLIENT_PEM,
        "mongo": { "auth": "x509", "options": "replicaSet=rs0" }
    });
    let id = connect(&manager, config(TLS_PORT, x509), "").await.unwrap();
    let databases = manager.driver(&id).await.unwrap().databases().await.unwrap();
    assert!(databases.iter().any(|database| database == "admin"), "{databases:?}");
}

#[tokio::test]
#[ignore = "requires the smoke Compose stack"]
async fn a_server_the_ca_does_not_vouch_for_and_a_plain_connection_are_refused() {
    let manager = ConnectionManager::new();
    // Without a CA file the computer's roots are used, and they do not include the smoke CA.
    let untrusted = json!({ "ssl_enabled": true, "mongo": { "auth": "password", "options": QUICK } });
    let error = connect(&manager, config(TLS_PORT, untrusted), PASSWORD).await.unwrap_err().to_string();
    assert!(error.contains("certificate") && error.ends_with("No server answered within 3 s."), "{error}");

    let plain = json!({ "mongo": { "auth": "password", "options": QUICK } });
    let error = connect(&manager, config(TLS_PORT, plain), PASSWORD).await.unwrap_err().to_string();
    assert!(error.ends_with("No server answered within 3 s."), "{error}");
}

fn admin_uri(port: u16) -> String {
    format!("mongodb://sqlmate:{PASSWORD}@127.0.0.1:{port}/?replicaSet=rs0")
}

/// Time series exist from MongoDB 5.0; the 4.4 smoke server has none.
fn has_time_series(name: &str) -> bool {
    name != "MongoDB 4.4"
}

/// A database with one of each kind of collection: `orders` (two documents and an index), a
/// capped `log` with a compound index, a view `recent`, a GridFS bucket `fs`, and a time-series
/// `metrics` where the server has them.
async fn fill(client: &Client, db: &str, time_series: bool) {
    let database = client.database(db);
    database.drop().await.unwrap();
    database.run_command(doc! { "create": "orders" }).await.unwrap();
    database.collection("orders").insert_many([doc! { "n": 1 }, doc! { "n": 2 }]).await.unwrap();
    database.run_command(doc! { "createIndexes": "orders", "indexes": [{ "key": { "n": 1 }, "name": "n_1" }] }).await.unwrap();
    database.run_command(doc! { "create": "log", "capped": true, "size": 8192, "max": 100 }).await.unwrap();
    database.collection("log").insert_many([doc! { "a": 1, "b": 1 }, doc! { "a": 2, "b": 2 }]).await.unwrap();
    database.run_command(doc! { "createIndexes": "log", "indexes": [{ "key": { "b": 1, "a": -1 }, "name": "b_1_a_-1" }] }).await.unwrap();
    database.run_command(doc! { "create": "recent", "viewOn": "orders", "pipeline": [] }).await.unwrap();
    database.collection("fs.files").insert_one(doc! { "filename": "a.txt", "length": 1 }).await.unwrap();
    database.collection("fs.chunks").insert_one(doc! { "n": 0, "data": "x" }).await.unwrap();
    if time_series {
        database.run_command(doc! { "create": "metrics", "timeseries": { "timeField": "t", "metaField": "m" } }).await.unwrap();
        database.collection("metrics").insert_one(doc! { "t": mongodb::bson::DateTime::now(), "m": 1, "v": 1 }).await.unwrap();
    }
}

async fn count(client: &Client, db: &str, collection: &str) -> u64 {
    client.database(db).collection::<mongodb::bson::Document>(collection).count_documents(doc! {}).await.unwrap()
}

async fn index_names(client: &Client, db: &str, collection: &str) -> Vec<String> {
    let mut names = client.database(db).collection::<mongodb::bson::Document>(collection).list_index_names().await.unwrap();
    names.sort();
    names
}

fn collection_action(value: Value) -> CollectionAction {
    serde_json::from_value(value).unwrap()
}

#[tokio::test]
#[ignore = "requires the smoke Compose stack"]
async fn collections_get_their_badges_on_every_server() {
    let manager = ConnectionManager::new();
    let db = "sqlmate_badges";
    for (name, port) in SERVERS {
        let client = client(&admin_uri(port), None).await;
        fill(&client, db, has_time_series(name)).await;
        let id = connect(&manager, config(port, json!({})), PASSWORD).await.unwrap();
        let found = QueryEngine::mongo_collections(&manager, &id, db).await.unwrap_or_else(|error| panic!("{name}: {error}"));
        let get = |collection: &str| found.iter().find(|info| info.name == collection).unwrap_or_else(|| panic!("{name}: no {collection} in {found:?}"));
        assert_eq!((get("orders").kind, get("orders").read_only.as_deref()), (CollectionKind::Collection, None), "{name}");
        assert!(get("log").capped, "{name}");
        assert_eq!(get("recent").kind, CollectionKind::View, "{name}");
        assert_eq!(get("recent").read_only.as_deref(), Some("Views are read-only."), "{name}");
        assert_eq!(get("fs.files").bucket.as_deref(), Some("fs"), "{name}");
        assert_eq!(get("fs.chunks").bucket.as_deref(), Some("fs"), "{name}");
        if has_time_series(name) {
            assert_eq!(get("metrics").kind, CollectionKind::TimeSeries, "{name}");
        }
        assert!(found.iter().all(|info| info.shard_key.is_none()), "{name}: a replica set has no shard keys");
        assert!(found.iter().filter(|info| info.name.starts_with("system.")).all(|info| info.system && info.read_only.is_some()), "{name}");
        client.database(db).drop().await.unwrap();
        manager.disconnect(&id).await.unwrap();
    }
}

#[tokio::test]
#[ignore = "requires the smoke Compose stack"]
async fn collections_are_created_emptied_and_dropped_on_every_server() {
    let manager = ConnectionManager::new();
    let db = "sqlmate_actions";
    for (name, port) in SERVERS {
        let client = client(&admin_uri(port), None).await;
        fill(&client, db, has_time_series(name)).await;
        let id = connect(&manager, config(port, json!({})), PASSWORD).await.unwrap();
        let run = |value: Value| {
            let action = collection_action(value);
            let manager = &manager;
            async move { QueryEngine::apply_collection_action(manager, &id, &action).await }
        };

        run(json!({ "action": "create", "db": db, "collection": "fresh" })).await.unwrap_or_else(|error| panic!("{name}: {error}"));
        let names: Vec<String> = QueryEngine::mongo_collections(&manager, &id, db).await.unwrap().into_iter().map(|info| info.name).collect();
        assert!(names.contains(&"fresh".to_string()), "{name}: {names:?}");
        let again = run(json!({ "action": "create", "db": db, "collection": "fresh" })).await.unwrap_err().to_string();
        assert_eq!(again, format!("There is already a collection \"fresh\" in {db}."), "{name}");

        run(json!({ "action": "truncate", "db": db, "collection": "orders" })).await.unwrap();
        assert_eq!(count(&client, db, "orders").await, 0, "{name}");
        assert_eq!(index_names(&client, db, "orders").await, ["_id_", "n_1"], "{name}");

        // 4.4 cannot delete from a capped collection: the plan creates it again, options and index included.
        let truncate_log = collection_action(json!({ "action": "truncate", "db": db, "collection": "log" }));
        let plan = QueryEngine::plan_collection_action(&manager, &id, &truncate_log).await.unwrap();
        let recreated = plan.statements.iter().any(|statement| statement.starts_with("db.createCollection(\"log\""));
        assert_eq!(recreated, name == "MongoDB 4.4", "{name}: {plan:?}");
        QueryEngine::apply_collection_action(&manager, &id, &truncate_log).await.unwrap_or_else(|error| panic!("{name}: {error}"));
        assert_eq!(count(&client, db, "log").await, 0, "{name}");
        assert_eq!(index_names(&client, db, "log").await, ["_id_", "b_1_a_-1"], "{name}");
        let log = QueryEngine::mongo_collections(&manager, &id, db).await.unwrap().into_iter().find(|info| info.name == "log").unwrap();
        assert!(log.capped, "{name}");
        let options = client.database(db).run_command(doc! { "listCollections": 1, "filter": { "name": "log" } }).await.unwrap();
        let options = options.get_document("cursor").unwrap().get_array("firstBatch").unwrap()[0].as_document().unwrap().get_document("options").unwrap().clone();
        assert_eq!(options.get("max").and_then(|max| max.as_i64().or(max.as_i32().map(i64::from))), Some(100), "{name}: {options}");

        if has_time_series(name) {
            run(json!({ "action": "truncate", "db": db, "collection": "metrics" })).await.unwrap_or_else(|error| panic!("{name}: {error}"));
            assert_eq!(count(&client, db, "metrics").await, 0, "{name}");
        }
        let view = run(json!({ "action": "truncate", "db": db, "collection": "recent" })).await.unwrap_err().to_string();
        assert_eq!(view, "A view holds no documents of its own.", "{name}");

        run(json!({ "action": "truncate", "db": db, "collection": "fs", "bucket": true })).await.unwrap();
        assert_eq!((count(&client, db, "fs.files").await, count(&client, db, "fs.chunks").await), (0, 0), "{name}");
        run(json!({ "action": "drop", "db": db, "collection": "fs", "bucket": true })).await.unwrap();
        run(json!({ "action": "drop", "db": db, "collection": "recent" })).await.unwrap();
        run(json!({ "action": "drop", "db": db, "collection": "orders" })).await.unwrap();
        let names: Vec<String> = QueryEngine::mongo_collections(&manager, &id, db).await.unwrap().into_iter().map(|info| info.name).collect();
        for gone in ["fs.files", "fs.chunks", "recent", "orders"] {
            assert!(!names.contains(&gone.to_string()), "{name}: {gone} in {names:?}");
        }
        let missing = run(json!({ "action": "drop", "db": db, "collection": "orders" })).await.unwrap_err().to_string();
        assert_eq!(missing, format!("There is no collection \"orders\" in {db}. Refresh the list."), "{name}");

        for own in ["admin", "local", "config"] {
            let refused = run(json!({ "action": "drop_database", "db": own })).await.unwrap_err().to_string();
            assert_eq!(refused, "SQLMate does not change MongoDB's own databases.", "{name}");
        }
        run(json!({ "action": "drop_database", "db": db })).await.unwrap();
        let databases = QueryEngine::get_databases(&manager, &id).await.unwrap();
        assert!(!databases.iter().any(|database| database == db), "{name}: {databases:?}");
        manager.disconnect(&id).await.unwrap();
    }
}

/// A user who may read documents but not list collections sees collection names only.
#[tokio::test]
#[ignore = "requires the smoke Compose stack"]
async fn a_user_who_may_not_list_collections_still_sees_their_names() {
    let manager = ConnectionManager::new();
    let db = "sqlmate_limited";
    for (name, port) in SERVERS {
        let client = client(&admin_uri(port), None).await;
        let database = client.database(db);
        database.drop().await.unwrap();
        database.collection("orders").insert_one(doc! { "n": 1 }).await.unwrap();
        database.collection("fs.files").insert_one(doc! { "n": 1 }).await.unwrap();
        database.collection("fs.chunks").insert_one(doc! { "n": 1 }).await.unwrap();
        database
            .run_command(doc! { "createRole": "findOnly", "privileges": [{ "resource": { "db": db, "collection": "" }, "actions": ["find"] }], "roles": [] })
            .await
            .unwrap();
        database.run_command(doc! { "createUser": "limited", "pwd": PASSWORD, "roles": ["findOnly"] }).await.unwrap();

        let limited = json!({ "username": "limited", "database": db, "mongo": { "auth": "password", "authDatabase": db, "options": "replicaSet=rs0" } });
        let id = connect(&manager, config(port, limited), PASSWORD).await.unwrap_or_else(|error| panic!("{name}: {error}"));
        let found = QueryEngine::mongo_collections(&manager, &id, db).await.unwrap_or_else(|error| panic!("{name}: {error}"));
        let names: Vec<&str> = found.iter().map(|info| info.name.as_str()).collect();
        assert_eq!(names, ["fs.chunks", "fs.files", "orders"], "{name}");
        assert_eq!(found[0].bucket.as_deref(), Some("fs"), "{name}");
        let databases = QueryEngine::get_databases(&manager, &id).await.unwrap();
        assert_eq!(databases, [db], "{name}");
        manager.disconnect(&id).await.unwrap();
        database.run_command(doc! { "dropAllUsersFromDatabase": 1 }).await.unwrap();
        database.run_command(doc! { "dropAllRolesFromDatabase": 1 }).await.unwrap();
        database.drop().await.unwrap();
    }
}

const SSH_PORT: u16 = 12222;

/// The smoke SSH server, which can reach the MongoDB services by their Compose names.
async fn through_ssh(extra: Value) -> Value {
    let fingerprint = inspect_host_key("127.0.0.1", SSH_PORT, None, std::path::Path::new("")).await.unwrap().key;
    let mut settings = json!({
        "ssh_enabled": true, "ssh_host": "127.0.0.1", "ssh_port": SSH_PORT,
        "ssh_username": "tunnel", "ssh_auth_method": "password", "ssh_password": PASSWORD,
        "ssh_host_fingerprint": fingerprint
    });
    settings.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
    settings
}

/// `mongo9` is a name only Docker's network knows, so only the SSH server can reach it. Its
/// replica set names its member 127.0.0.1:27090, which means nothing to the SSH server, so these
/// connect to the one server directly; the three-member set behind SSH tests discovery.
#[tokio::test]
#[ignore = "requires the smoke Compose stack"]
async fn both_ssh_routes_reach_a_server_only_the_ssh_server_can_name() {
    let manager = ConnectionManager::new();
    let socks = through_ssh(json!({ "host": "mongo9:27090", "mongo": { "auth": "password", "options": "directConnection=true" } })).await;
    let id = connect(&manager, config(27090, socks), PASSWORD).await.unwrap();
    assert!(manager.document_driver(&id).await.unwrap().server().version.starts_with("9.0."));
    let databases = QueryEngine::get_databases(&manager, &id).await.unwrap();
    assert!(databases.iter().any(|database| database == "admin"), "{databases:?}");
    manager.disconnect(&id).await.unwrap();

    let direct = through_ssh(json!({ "host": "mongo9:27090", "mongo": { "auth": "password", "route": "direct" } })).await;
    let id = connect(&manager, config(27090, direct), PASSWORD).await.unwrap();
    assert!(manager.document_driver(&id).await.unwrap().server().version.starts_with("9.0."));
    manager.disconnect(&id).await.unwrap();

    let without = json!({ "host": "mongo9:27090", "mongo": { "auth": "password", "options": "directConnection=true&serverSelectionTimeoutMS=3000" } });
    let error = connect(&manager, config(27090, without), PASSWORD).await.unwrap_err().to_string();
    assert!(error.ends_with("No server answered within 3 s."), "{error}");
}

#[tokio::test]
#[ignore = "requires the smoke Compose stack"]
async fn a_server_the_ssh_server_cannot_reach_is_named_in_the_error() {
    let manager = ConnectionManager::new();
    let closed = through_ssh(json!({ "host": "mongo9:1", "mongo": { "auth": "password", "options": "directConnection=true&serverSelectionTimeoutMS=3000" } })).await;
    let error = connect(&manager, config(27090, closed), PASSWORD).await.unwrap_err().to_string();
    assert!(error.contains("mongo9:1") && error.contains("Host unreachable"), "{error}");
    assert!(error.ends_with("No server answered within 3 s. The SSH server could not open a connection to that address. Check the hosts and ports as the SSH server sees them."), "{error}");
}

/// The three-member set behind SSH (`smoke/mongo/init-rs.sh`). Its names exist only on Docker's
/// internal network.
const RS_HOSTS: &str = "mongo-rs1,mongo-rs2,mongo-rs3";
const RS_CA: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../smoke/mongo-rs-tls/ca.crt");

/// The step-down test moves the primary; the other tests on the set wait for it.
static REPLICA_SET: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

async fn replica_set_over_ssh(extra: Value) -> ConnectionConfig {
    let mut settings = json!({ "host": RS_HOSTS, "port": 27017, "mongo": { "auth": "password", "options": "replicaSet=rs0" } });
    settings.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
    config(27017, through_ssh(settings).await)
}

/// A driver client of the test's own through a bridge over the smoke SSH server, for what the
/// app does not offer: `hello` and step-down. Keep the bridge while using the client.
async fn raw_client_over_ssh() -> (Client, SocksBridge) {
    let bridge = socks_bridge::open(SshSession::open(&replica_set_over_ssh(json!({})).await).await.unwrap()).await.unwrap();
    let mut options = ClientOptions::parse(format!("mongodb://sqlmate:{PASSWORD}@{RS_HOSTS}/?replicaSet=rs0")).await.unwrap();
    options.server_selection_timeout = Some(Duration::from_secs(20));
    options.socks5_proxy = Some(
        Socks5Proxy::builder().host("127.0.0.1").port(bridge.port).authentication((bridge.username.clone(), bridge.password.clone())).build(),
    );
    (Client::with_options(options).unwrap(), bridge)
}

fn create_collection(db: &str, collection: &str) -> CollectionAction {
    collection_action(json!({ "action": "create", "db": db, "collection": collection }))
}

#[tokio::test]
#[ignore = "requires the smoke Compose stack"]
async fn the_replica_set_route_finds_every_member_and_follows_a_step_down() {
    let _set = REPLICA_SET.lock().await;
    let manager = ConnectionManager::new();
    let id = connect(&manager, replica_set_over_ssh(json!({})).await, PASSWORD).await.unwrap();
    assert_eq!(manager.document_driver(&id).await.unwrap().server().topology, Topology::ReplicaSet { name: "rs0".into() });
    let db = "sqlmate_failover";
    let _ = QueryEngine::apply_collection_action(&manager, &id, &collection_action(json!({ "action": "drop_database", "db": db }))).await;
    QueryEngine::apply_collection_action(&manager, &id, &create_collection(db, "before")).await.unwrap();

    let (raw, _bridge) = raw_client_over_ssh().await;
    let hello = raw.database("admin").run_command(doc! { "hello": 1 }).await.unwrap();
    let mut hosts: Vec<&str> = hello.get_array("hosts").unwrap().iter().filter_map(|host| host.as_str()).collect();
    hosts.sort();
    assert_eq!(hosts, ["mongo-rs1:27017", "mongo-rs2:27017", "mongo-rs3:27017"]);
    let old_primary = hello.get_str("primary").unwrap().to_string();

    // The primary closes its connections as it steps down, so the reply may be lost.
    let _ = raw.database("admin").run_command(doc! { "replSetStepDown": 15, "secondaryCatchUpPeriodSecs": 5 }).await;
    let started = std::time::Instant::now();
    loop {
        match QueryEngine::apply_collection_action(&manager, &id, &create_collection(db, "after")).await {
            Ok(()) => break,
            Err(error) if started.elapsed() < Duration::from_secs(30) => {
                eprintln!("waiting for a new primary: {error}");
                tokio::time::sleep(Duration::from_millis(500)).await;
            }
            Err(error) => panic!("no write within 30 s of the step-down: {error}"),
        }
    }
    let primary = raw.database("admin").run_command(doc! { "hello": 1 }).await.unwrap().get_str("primary").unwrap().to_string();
    assert_ne!(primary, old_primary, "the write went to a new primary");
    let names: Vec<String> = QueryEngine::mongo_collections(&manager, &id, db).await.unwrap().into_iter().map(|info| info.name).collect();
    assert_eq!(names, ["after", "before"]);
    QueryEngine::apply_collection_action(&manager, &id, &collection_action(json!({ "action": "drop_database", "db": db }))).await.unwrap();
    manager.disconnect(&id).await.unwrap();
}

#[tokio::test]
#[ignore = "requires the smoke Compose stack"]
async fn the_replica_set_is_out_of_reach_without_ssh() {
    let manager = ConnectionManager::new();
    let settings = json!({ "host": RS_HOSTS, "port": 27017, "mongo": { "auth": "password", "options": QUICK } });
    let error = connect(&manager, config(27017, settings), PASSWORD).await.unwrap_err().to_string();
    assert!(error.ends_with("No server answered within 3 s."), "{error}");
}

#[tokio::test]
#[ignore = "requires the smoke Compose stack"]
async fn tls_through_the_bridge_checks_each_members_own_name() {
    let _set = REPLICA_SET.lock().await;
    let manager = ConnectionManager::new();
    let id = connect(&manager, replica_set_over_ssh(json!({ "ssl_enabled": true, "ssl_ca_path": RS_CA })).await, PASSWORD).await.unwrap();
    let databases = QueryEngine::get_databases(&manager, &id).await.unwrap();
    assert!(databases.iter().any(|database| database == "admin"), "{databases:?}");
    manager.disconnect(&id).await.unwrap();

    // Another name for mongo-rs1, which its certificate does not hold.
    let wrong = json!({
        "host": "mongo-wrong-name", "ssl_enabled": true, "ssl_ca_path": RS_CA,
        "mongo": { "auth": "password", "options": "directConnection=true&serverSelectionTimeoutMS=3000" }
    });
    let error = connect(&manager, replica_set_over_ssh(wrong).await, PASSWORD).await.unwrap_err().to_string();
    assert!(error.contains(r#"certificate not valid for name "mongo-wrong-name""#), "{error}");
}

#[tokio::test]
#[ignore = "requires the smoke Compose stack"]
async fn the_direct_route_reaches_the_first_member_only_and_refuses_tls() {
    let _set = REPLICA_SET.lock().await;
    let manager = ConnectionManager::new();
    let direct = json!({ "mongo": { "auth": "password", "route": "direct" } });
    let id = connect(&manager, replica_set_over_ssh(direct).await, PASSWORD).await.unwrap();
    let databases = QueryEngine::get_databases(&manager, &id).await.unwrap();
    assert!(databases.iter().any(|database| database == "admin"), "{databases:?}");
    manager.disconnect(&id).await.unwrap();

    let tls = json!({ "ssl_enabled": true, "ssl_ca_path": RS_CA, "mongo": { "auth": "password", "route": "direct" } });
    let error = connect(&manager, replica_set_over_ssh(tls).await, PASSWORD).await.unwrap_err().to_string();
    assert_eq!(error, mongo_adapter::TLS_OVER_FORWARD);
}

// Reading documents (Plan 5).

fn packed(doc: Document) -> Packed {
    mongo_query::pack(&RawDocumentBuf::try_from(&doc).unwrap())
}

fn find_request(db: &str, collection: &str, filter: Document, sort: Option<Document>, page_size: u32) -> FindRequest {
    FindRequest {
        db: db.into(),
        collection: collection.into(),
        filter: packed(filter),
        sort: sort.map(packed),
        projection: None,
        page_size,
        after: None,
        skip: None,
        allow_disk_use: false,
        query_id: Uuid::new_v4(),
    }
}

type Queries = Mutex<HashMap<Uuid, CancellationToken>>;

/// Every page in turn, as the tab's Next does: from the last row's id, or with skip.
async fn page_all(manager: &ConnectionManager, id: Uuid, mut request: FindRequest, keyed: bool) -> Vec<Packed> {
    let queries = Queries::default();
    let mut ids = Vec::new();
    loop {
        request.query_id = Uuid::new_v4();
        let page = QueryEngine::mongo_find(manager, &queries, id, &request).await.unwrap();
        assert!(page.rows.len() <= request.page_size as usize);
        ids.extend(page.rows.iter().map(|row| row.id.clone().unwrap()));
        if !page.more {
            return ids;
        }
        if keyed {
            request.after = page.rows.last().unwrap().id.clone();
        } else {
            request.skip = Some(request.skip.unwrap_or(0) + u64::from(request.page_size));
        }
    }
}

/// What one find without paging returns, in the server's own order.
async fn every_id(client: &Client, db: &str, collection: &str, sort: Document) -> Vec<Packed> {
    let docs: Vec<RawDocumentBuf> =
        client.database(db).collection(collection).find(doc! {}).sort(sort).await.unwrap().try_collect().await.unwrap();
    docs.iter().map(|doc| mongo_query::pack_id(doc).unwrap()).collect()
}

/// 10,000 documents whose `_id`s are Int32 and Int64 numbers that interleave, strings,
/// ObjectIds and dates.
async fn fill_mixed(client: &Client, db: &str) {
    let database = client.database(db);
    database.drop().await.unwrap();
    let mut docs = Vec::new();
    for i in 0..2_000_i64 {
        docs.push(doc! { "_id": (2 * i) as i32, "n": i });
        docs.push(doc! { "_id": 2 * i + 1, "n": i });
        docs.push(doc! { "_id": format!("k{i:05}"), "n": i });
        docs.push(doc! { "_id": ObjectId::new(), "n": i });
        docs.push(doc! { "_id": DateTime::from_millis(1_700_000_000_000 + i), "n": i });
    }
    database.collection::<Document>("mixed").insert_many(docs).await.unwrap();
}

#[tokio::test]
#[ignore = "requires the smoke Compose stack"]
async fn mixed_ids_page_completely_in_both_directions_on_every_server() {
    let manager = ConnectionManager::new();
    let db = "sqlmate_paging";
    for (name, port) in SERVERS {
        let client = client(&admin_uri(port), None).await;
        fill_mixed(&client, db).await;
        let id = connect(&manager, config(port, json!({})), PASSWORD).await.unwrap();
        for (sort, direction) in [(None, 1), (Some(doc! { "_id": -1 }), -1)] {
            let paged = page_all(&manager, id, find_request(db, "mixed", doc! {}, sort, 200), true).await;
            let all = every_id(&client, db, "mixed", doc! { "_id": direction }).await;
            assert_eq!(paged.len(), 10_000, "{name} {direction}");
            assert!(paged == all, "{name} {direction}: the pages differ from one sorted find");
        }
        manager.disconnect(&id).await.unwrap();
    }
}

/// Every `stage` and `indexName` in an explain reply, however the server nests its plan.
fn plan_parts(value: &Bson, stages: &mut Vec<String>, indexes: &mut Vec<String>) {
    match value {
        Bson::Document(doc) => {
            for (key, value) in doc {
                match (key.as_str(), value) {
                    ("stage", Bson::String(stage)) => stages.push(stage.clone()),
                    ("indexName", Bson::String(index)) => indexes.push(index.clone()),
                    // Plans the server considered and rejected say nothing of the chosen one.
                    ("rejectedPlans", _) => {}
                    _ => plan_parts(value, stages, indexes),
                }
            }
        }
        Bson::Array(items) => items.iter().for_each(|item| plan_parts(item, stages, indexes)),
        _ => {}
    }
}

#[tokio::test]
#[ignore = "requires the smoke Compose stack"]
async fn key_paging_reads_the_id_index_without_sorting_on_every_server() {
    let db = "sqlmate_explain";
    for (name, port) in SERVERS {
        let client = client(&admin_uri(port), None).await;
        let database = client.database(db);
        database.drop().await.unwrap();
        let ids: Vec<ObjectId> = (0..1_000).map(|_| ObjectId::new()).collect();
        database.collection::<Document>("oids").insert_many(ids.iter().map(|id| doc! { "_id": id })).await.unwrap();
        fill_mixed(&client, db).await;
        database.collection::<Document>("oids").insert_many(ids.iter().map(|id| doc! { "_id": id })).await.unwrap();
        for (collection, after) in [("oids", Bson::ObjectId(ids[500])), ("mixed", Bson::Int32(500))] {
            for descending in [false, true] {
                let filter = mongo_query::page_filter(&doc! {}, descending, Some(&after));
                let find = doc! { "find": collection, "filter": filter, "sort": { "_id": if descending { -1 } else { 1 } }, "limit": 51 };
                let explain = database.run_command(doc! { "explain": find, "verbosity": "queryPlanner" }).await.unwrap();
                let (mut stages, mut indexes) = (Vec::new(), Vec::new());
                plan_parts(&Bson::Document(explain.get_document("queryPlanner").unwrap().clone()), &mut stages, &mut indexes);
                eprintln!("{name} {collection} descending={descending}: stages {stages:?}, indexes {indexes:?}");
                assert!(!stages.iter().any(|stage| stage == "COLLSCAN" || stage == "SORT"), "{name} {collection}: {stages:?}");
                assert!(indexes.iter().all(|index| index == "_id_") && !indexes.is_empty(), "{name} {collection}: {indexes:?}");
            }
        }
    }
}

#[tokio::test]
#[ignore = "requires the smoke Compose stack"]
async fn other_sorts_page_with_skip_and_keep_one_order_on_every_server() {
    let manager = ConnectionManager::new();
    let db = "sqlmate_skip";
    for (name, port) in SERVERS {
        let client = client(&admin_uri(port), None).await;
        let database = client.database(db);
        database.drop().await.unwrap();
        // Three values of `g` among 300 documents, inserted out of `_id` order.
        let docs = (0..300).map(|i| doc! { "_id": (i * 7) % 300, "g": i % 3 });
        database.collection::<Document>("grouped").insert_many(docs).await.unwrap();
        let id = connect(&manager, config(port, json!({})), PASSWORD).await.unwrap();
        for direction in [1, -1] {
            let request = find_request(db, "grouped", doc! {}, Some(doc! { "g": direction }), 50);
            let paged = page_all(&manager, id, request, false).await;
            let all = every_id(&client, db, "grouped", doc! { "g": direction, "_id": 1 }).await;
            assert_eq!(paged.len(), 300, "{name}");
            assert!(paged == all, "{name} {direction}: skip pages differ from one sorted find");
        }
        manager.disconnect(&id).await.unwrap();
    }
}

fn count_request(db: &str, collection: &str, filter: Document, capped: bool) -> CountRequest {
    CountRequest { db: db.into(), collection: collection.into(), filter: packed(filter), capped, query_id: Uuid::new_v4() }
}

/// About 10 ms of server-side JavaScript per document.
fn slow() -> Document {
    doc! { "$where": "sleep(10) || true" }
}

#[tokio::test]
#[ignore = "requires the smoke Compose stack"]
async fn counts_are_estimated_then_exact_and_a_slow_one_gives_up_on_every_server() {
    let db = "sqlmate_counts";
    let checks = SERVERS.map(|(name, port)| async move {
        let manager = ConnectionManager::new();
        let queries = Queries::default();
        let client = client(&admin_uri(port), None).await;
        fill_mixed(&client, db).await;
        let database = client.database(db);
        database.run_command(doc! { "create": "mixed_view", "viewOn": "mixed", "pipeline": [] }).await.unwrap();
        database.run_command(doc! { "create": "log", "capped": true, "size": 8192 }).await.unwrap();
        database.collection::<Document>("log").insert_many([doc! { "a": 1 }, doc! { "a": 2 }, doc! { "a": 3 }]).await.unwrap();
        let id = connect(&manager, config(port, json!({})), PASSWORD).await.unwrap();

        let first = QueryEngine::mongo_find(&manager, &queries, id, &find_request(db, "mixed", doc! {}, None, 25)).await.unwrap();
        assert_eq!(first.estimated, Some(10_000), "{name}");
        let filtered = find_request(db, "mixed", doc! { "n": { "$lt": 10 } }, None, 25);
        assert_eq!(QueryEngine::mongo_find(&manager, &queries, id, &filtered).await.unwrap().estimated, None, "{name}");
        let mut second = find_request(db, "mixed", doc! {}, None, 25);
        second.after = first.rows.last().unwrap().id.clone();
        assert_eq!(QueryEngine::mongo_find(&manager, &queries, id, &second).await.unwrap().estimated, None, "{name}");
        let view = find_request(db, "mixed_view", doc! {}, None, 25);
        assert_eq!(QueryEngine::mongo_find(&manager, &queries, id, &view).await.unwrap().estimated, None, "{name}");

        let count = |collection: &str, filter: Document, capped: bool| {
            let request = count_request(db, collection, filter, capped);
            let (manager, queries) = (&manager, &queries);
            async move { QueryEngine::mongo_count(manager, queries, id, &request).await }
        };
        assert_eq!(count("mixed", doc! {}, true).await, Ok(Some(10_000)), "{name}");
        assert_eq!(count("mixed", doc! { "n": { "$lt": 10 } }, true).await, Ok(Some(50)), "{name}");
        assert_eq!(count("mixed_view", doc! {}, true).await, Ok(Some(10_000)), "{name}");
        assert_eq!(count("log", doc! {}, true).await, Ok(Some(3)), "{name}");
        // The aggregation `countDocuments` uses refuses `$where`; the `count` command takes it.
        assert_eq!(count("log", doc! { "$where": "this.a > 1" }, true).await, Ok(Some(2)), "{name}");
        let started = std::time::Instant::now();
        assert_eq!(count("mixed", slow(), true).await, Ok(None), "{name}");
        assert!(started.elapsed() < Duration::from_secs(15), "{name}: {:?}", started.elapsed());
        manager.disconnect(&id).await.unwrap();
    });
    futures::future::join_all(checks).await;
}

/// The header and documents of a `mongo_documents` reply.
fn frames(bytes: &[u8]) -> Vec<Document> {
    let mut docs = Vec::new();
    let mut rest = bytes;
    while !rest.is_empty() {
        let len = i32::from_le_bytes(rest[..4].try_into().unwrap()) as usize;
        docs.push(Document::try_from(mongodb::bson::RawDocument::from_bytes(&rest[..len]).unwrap()).unwrap());
        rest = &rest[len..];
    }
    docs
}

#[tokio::test]
#[ignore = "requires the smoke Compose stack"]
async fn whole_documents_load_in_order_with_stubs_past_16_mib_on_every_server() {
    let manager = ConnectionManager::new();
    let db = "sqlmate_documents";
    let six_mib = "x".repeat(6 * 1024 * 1024);
    for (name, port) in SERVERS {
        let client = client(&admin_uri(port), None).await;
        let database = client.database(db);
        database.drop().await.unwrap();
        let docs = [
            doc! { "_id": "a", "small": true },
            doc! { "_id": "b", "pad": &six_mib },
            doc! { "_id": "c", "pad": &six_mib },
            doc! { "_id": "d", "pad": &six_mib },
        ];
        for doc in docs {
            database.collection::<Document>("big").insert_one(doc).await.unwrap();
        }
        let id = connect(&manager, config(port, json!({})), PASSWORD).await.unwrap();
        let ids: Vec<Packed> = ["c", "a", "b", "d", "gone"].iter().map(|key| packed(doc! { "_id": *key })).collect();
        let reply = frames(&QueryEngine::mongo_documents(&manager, &id, db, "big", &ids, None).await.unwrap());
        let header = &reply[0];
        assert_eq!(header.get_array("docs").unwrap(), &vec![Bson::Int32(0), Bson::Int32(1), Bson::Int32(2)], "{name}");
        let stub = header.get_array("stubs").unwrap()[0].as_document().unwrap();
        assert_eq!(stub.get_i32("index").unwrap(), 3, "{name}");
        assert!(stub.get_i64("size").unwrap() > 6 * 1024 * 1024, "{name}");
        assert_eq!(header.get_array("missing").unwrap(), &vec![Bson::Int32(4)], "{name}");
        let keys: Vec<&str> = reply[1..].iter().map(|doc| doc.get_str("_id").unwrap()).collect();
        assert_eq!(keys, ["c", "a", "b"], "{name}");
        // A stub loads alone.
        let alone = frames(&QueryEngine::mongo_documents(&manager, &id, db, "big", &ids[3..4], None).await.unwrap());
        assert_eq!(alone[1].get_str("_id").unwrap(), "d", "{name}");
        // With the tab's projection, what the grid shows; `_id: 0` is refused as for a page.
        let small = packed(doc! { "small": 1 });
        let projected = frames(&QueryEngine::mongo_documents(&manager, &id, db, "big", &ids[1..2], Some(&small)).await.unwrap());
        assert_eq!(projected[1], doc! { "_id": "a", "small": true }, "{name}");
        let hidden = packed(doc! { "_id": 0 });
        let refused = QueryEngine::mongo_documents(&manager, &id, db, "big", &ids[1..2], Some(&hidden)).await.unwrap_err();
        assert_eq!(refused.to_string(), mongo_query::NO_ID, "{name}");
        manager.disconnect(&id).await.unwrap();
    }
}

#[tokio::test]
#[ignore = "requires the smoke Compose stack"]
async fn the_sampler_reads_collections_views_and_time_series_on_every_server() {
    let manager = ConnectionManager::new();
    let db = "sqlmate_sample";
    for (name, port) in SERVERS {
        let client = client(&admin_uri(port), None).await;
        fill_mixed(&client, db).await;
        let database = client.database(db);
        database.run_command(doc! { "create": "mixed_view", "viewOn": "mixed", "pipeline": [] }).await.unwrap();
        let id = connect(&manager, config(port, json!({})), PASSWORD).await.unwrap();

        let sample = QueryEngine::mongo_sample(&manager, &id, db, "mixed").await.unwrap();
        assert_eq!(sample.sampled, 1_000, "{name}");
        let field = |path: &str| sample.fields.iter().find(|field| field.path == [path]).unwrap().clone();
        let id_types: Vec<String> = field("_id").types.into_iter().map(|(kind, _)| kind).collect();
        assert!(id_types.len() >= 4, "{name}: {id_types:?}");
        assert_eq!(field("n").present, 1_000, "{name}");
        let view = QueryEngine::mongo_sample(&manager, &id, db, "mixed_view").await.unwrap();
        assert_eq!(view.sampled, 100, "{name}");
        if has_time_series(name) {
            database.run_command(doc! { "create": "metrics", "timeseries": { "timeField": "t", "metaField": "m" } }).await.unwrap();
            let docs = (0..150).map(|i| doc! { "t": DateTime::from_millis(1_700_000_000_000 + i * 1_000), "m": "a", "v": i });
            database.collection::<Document>("metrics").insert_many(docs).await.unwrap();
            let series = QueryEngine::mongo_sample(&manager, &id, db, "metrics").await.unwrap();
            assert_eq!(series.sampled, 100, "{name}");
            let t = series.fields.iter().find(|field| field.path == ["t"]).unwrap();
            assert_eq!(t.types, vec![("Date".to_string(), 100)], "{name}");
        }
        manager.disconnect(&id).await.unwrap();
    }
}

/// This user's operations on the server that carry the request's comment.
async fn running(client: &Client, query_id: Uuid) -> usize {
    let pipeline = [doc! { "$currentOp": {} }, doc! { "$match": { "command.comment": format!("sqlmate:{query_id}") } }];
    let ops: Vec<Document> = client.database("admin").aggregate(pipeline).await.unwrap().try_collect().await.unwrap();
    ops.len()
}

async fn until_running(client: &Client, query_id: Uuid) {
    for _ in 0..100 {
        if running(client, query_id).await > 0 {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("the find never showed in $currentOp");
}

#[tokio::test]
#[ignore = "requires the smoke Compose stack"]
async fn stop_ends_a_slow_find_on_the_server_on_every_server() {
    let manager = ConnectionManager::new();
    let db = "sqlmate_stop";
    for (name, port) in SERVERS {
        let client = client(&admin_uri(port), None).await;
        let database = client.database(db);
        database.drop().await.unwrap();
        database.collection::<Document>("slow").insert_many((0..500).map(|i| doc! { "_id": i })).await.unwrap();
        let id = connect(&manager, config(port, json!({})), PASSWORD).await.unwrap();

        // killOp alone, from SQLMate's connection, ends a find sent on another one.
        let query_id = Uuid::new_v4();
        let other = client.clone();
        let find = tokio::spawn(async move {
            let slow_docs = other.database(db).collection::<Document>("slow");
            slow_docs.find(slow()).comment(format!("sqlmate:{query_id}")).await?.try_collect::<Vec<_>>().await
        });
        until_running(&client, query_id).await;
        manager.document_driver(&id).await.unwrap().kill(query_id).await.unwrap();
        let ended = tokio::time::timeout(Duration::from_secs(5), find).await.expect("killOp ended the find").unwrap();
        let error = ended.unwrap_err().to_string();
        assert!(error.contains("11601"), "{name}: {error}");

        // Stop in the tab: `cancel_query` takes the id out and cancels its token.
        let queries = Queries::default();
        let request = find_request(db, "slow", slow(), None, 25);
        let stop = async {
            until_running(&client, request.query_id).await;
            queries.lock().await.remove(&request.query_id).unwrap().cancel();
        };
        let (result, ()) = tokio::join!(QueryEngine::mongo_find(&manager, &queries, id, &request), stop);
        assert_eq!(result.unwrap_err(), "Cancelled", "{name}");
        // killOp marks the find; it ends at its next check for interruption.
        let mut left = running(&client, request.query_id).await;
        for _ in 0..60 {
            if left == 0 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
            left = running(&client, request.query_id).await;
        }
        assert_eq!(left, 0, "{name}: the find still runs on the server");
        manager.disconnect(&id).await.unwrap();
    }
}

// Editing documents (Plan 6).

/// A value as the interface packs it: `{v: value}`.
fn pv(value: impl Into<Bson>) -> String {
    packed(doc! { "v": value.into() }).0
}

fn pid(id: impl Into<Bson>) -> String {
    packed(doc! { "_id": id.into() }).0
}

fn dec(text: &str) -> mongodb::bson::Decimal128 {
    text.parse().unwrap()
}

fn change_set(db: &str, collection: &str, extra: Value) -> DocChangeSet {
    let mut set = json!({ "db": db, "collection": collection });
    set.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
    serde_json::from_value(set).unwrap()
}

fn one_edit(db: &str, collection: &str, id: impl Into<Bson>, changes: Value) -> DocChangeSet {
    change_set(db, collection, json!({ "edits": [{ "id": pid(id), "changes": changes }] }))
}

async fn stored(client: &Client, db: &str, collection: &str, id: impl Into<Bson>) -> Option<Document> {
    client.database(db).collection::<Document>(collection).find_one(doc! { "_id": id.into() }).await.unwrap()
}

fn statuses(report: &ApplyReport) -> Vec<EditStatus> {
    report.edits.iter().map(|result| result.status).collect()
}

fn inserted_ids(report: &ApplyReport) -> Vec<Bson> {
    report.inserted.iter().map(|id| mongo_query::unpack_id(id).unwrap()).collect()
}

#[tokio::test]
#[ignore = "requires the smoke Compose stack"]
async fn every_change_kind_applies_and_keeps_its_types_on_every_server() {
    let manager = ConnectionManager::new();
    let db = "sqlmate_edits";
    for (name, port) in SERVERS {
        let client = client(&admin_uri(port), None).await;
        let database = client.database(db);
        database.drop().await.unwrap();
        let uuid = mongodb::bson::Uuid::new();
        let loaded = doc! {
            "_id": 1, "i": 1, "l": 1_i64, "d": 1.5, "dec": dec("1.0"), "date": DateTime::from_millis(0), "u": uuid,
            "nested": { "x": 1 }, "items": [{ "qty": 1 }, { "qty": 2 }], "tags": ["a", "b", "c"], "old": true, "name": "Lamp",
        };
        database.collection::<Document>("items").insert_one(loaded).await.unwrap();
        let id = connect(&manager, config(port, json!({})), PASSWORD).await.unwrap();
        let new_uuid = mongodb::bson::Uuid::new();
        let set = one_edit(db, "items", 1, json!([
            { "op": "set", "path": ["i"], "original": pv(1), "value": pv(7) },
            { "op": "set", "path": ["l"], "original": pv(1_i64), "value": pv(9_007_199_254_740_993_i64) },
            { "op": "set", "path": ["d"], "original": pv(1.5), "value": pv(1.0) },
            { "op": "set", "path": ["dec"], "original": pv(dec("1.0")), "value": pv(dec("12.50")) },
            { "op": "set", "path": ["date"], "original": pv(DateTime::from_millis(0)), "value": pv(DateTime::from_millis(-1)) },
            { "op": "set", "path": ["late"], "value": pv(DateTime::from_millis(253_402_300_800_000)) },
            { "op": "set", "path": ["u"], "original": pv(uuid), "value": pv(new_uuid) },
            { "op": "set", "path": ["nested", "x"], "original": pv(1), "value": pv(2) },
            { "op": "set", "path": ["items", 1, "qty"], "original": pv(2), "value": pv(5) },
            { "op": "set", "path": ["tags"], "original": pv(vec!["a", "b", "c"]), "value": pv(vec!["a", "c"]) },
            { "op": "unset", "path": ["old"], "original": pv(true) },
            { "op": "rename", "path": ["name"], "to": "title", "original": pv("Lamp") },
        ]));
        let review = QueryEngine::mongo_plan_changes(&manager, &id, &set).await.unwrap();
        assert_eq!(review.statements.len(), 2, "{name}");
        let report = QueryEngine::mongo_apply_changes(&manager, &id, &set).await.unwrap();
        assert_eq!(statuses(&report), [EditStatus::Applied], "{name}: {report:?}");
        let doc = stored(&client, db, "items", 1).await.unwrap();
        assert_eq!(doc.get("i"), Some(&Bson::Int32(7)), "{name}");
        assert_eq!(doc.get("l"), Some(&Bson::Int64(9_007_199_254_740_993)), "{name}");
        assert_eq!(doc.get("d"), Some(&Bson::Double(1.0)), "{name}");
        assert_eq!(doc.get("dec"), Some(&Bson::Decimal128(dec("12.50"))), "{name}");
        assert_eq!(doc.get("date"), Some(&Bson::DateTime(DateTime::from_millis(-1))), "{name}");
        assert_eq!(doc.get("late"), Some(&Bson::DateTime(DateTime::from_millis(253_402_300_800_000))), "{name}");
        assert_eq!(doc.get("u"), Some(&Bson::from(new_uuid)), "{name}");
        assert_eq!(doc.get_document("nested").unwrap(), &doc! { "x": 2 }, "{name}");
        assert_eq!(doc.get_array("items").unwrap(), &vec![Bson::Document(doc! { "qty": 1 }), Bson::Document(doc! { "qty": 5 })], "{name}");
        assert_eq!(doc.get_array("tags").unwrap(), &vec![Bson::from("a"), Bson::from("c")], "{name}");
        assert!(!doc.contains_key("old") && !doc.contains_key("name"), "{name}");
        assert_eq!(doc.get_str("title").unwrap(), "Lamp", "{name}");
        let kept: Vec<&str> = doc.keys().take(10).map(String::as_str).collect();
        assert_eq!(kept, ["_id", "i", "l", "d", "dec", "date", "u", "nested", "items", "tags"], "{name}: fields keep their places");
        manager.disconnect(&id).await.unwrap();
    }
}

#[tokio::test]
#[ignore = "requires the smoke Compose stack"]
async fn a_change_made_meanwhile_is_kept_and_only_overwrite_replaces_it_on_every_server() {
    let manager = ConnectionManager::new();
    let db = "sqlmate_conflicts";
    for (name, port) in SERVERS {
        let client = client(&admin_uri(port), None).await;
        let database = client.database(db);
        database.drop().await.unwrap();
        let other = database.collection::<Document>("notes");
        other.insert_one(doc! { "_id": 1, "qty": 1, "note": "a" }).await.unwrap();
        let id = connect(&manager, config(port, json!({})), PASSWORD).await.unwrap();
        let note = |from: &str, to: &str| one_edit(db, "notes", 1, json!([{ "op": "set", "path": ["note"], "original": pv(from), "value": pv(to) }]));

        // Another client changes a field this edit leaves alone: the edit still applies.
        other.update_one(doc! { "_id": 1 }, doc! { "$set": { "qty": 2 } }).await.unwrap();
        let report = QueryEngine::mongo_apply_changes(&manager, &id, &note("a", "b")).await.unwrap();
        assert_eq!(statuses(&report), [EditStatus::Applied], "{name}");
        assert_eq!(stored(&client, db, "notes", 1).await.unwrap(), doc! { "_id": 1, "qty": 2, "note": "b" }, "{name}");

        // And one this edit changes: refused, and nothing is written to the document.
        other.update_one(doc! { "_id": 1 }, doc! { "$set": { "note": "theirs", "qty": 3 } }).await.unwrap();
        let report = QueryEngine::mongo_apply_changes(&manager, &id, &note("b", "mine")).await.unwrap();
        assert_eq!(statuses(&report), [EditStatus::Conflict], "{name}");
        assert!(report.edits[0].message.as_deref().unwrap().contains("changed this document after you loaded it"), "{name}");
        assert_eq!(stored(&client, db, "notes", 1).await.unwrap(), doc! { "_id": 1, "qty": 3, "note": "theirs" }, "{name}");

        // Overwrite finds the document by _id alone and sets only the edited field: their qty stays.
        let mut overwrite = note("b", "mine");
        overwrite.overwrite = true;
        let report = QueryEngine::mongo_apply_changes(&manager, &id, &overwrite).await.unwrap();
        assert_eq!(statuses(&report), [EditStatus::Applied], "{name}");
        assert_eq!(stored(&client, db, "notes", 1).await.unwrap(), doc! { "_id": 1, "qty": 3, "note": "mine" }, "{name}");

        // Deleted meanwhile.
        other.delete_one(doc! { "_id": 1 }).await.unwrap();
        let report = QueryEngine::mongo_apply_changes(&manager, &id, &note("mine", "again")).await.unwrap();
        assert_eq!(statuses(&report), [EditStatus::Deleted], "{name}");
        assert_eq!(report.edits[0].message.as_deref(), Some("This document was deleted after you loaded it."), "{name}");
        assert!(stored(&client, db, "notes", 1).await.is_none(), "{name}: nothing is created");
        manager.disconnect(&id).await.unwrap();
    }
}

#[tokio::test]
#[ignore = "requires the smoke Compose stack"]
async fn a_field_made_into_an_array_holding_the_loaded_value_is_a_conflict_on_every_server() {
    let manager = ConnectionManager::new();
    let db = "sqlmate_array_guards";
    // What was loaded, and what another client made of it: an array that holds the loaded value, which a plain
    // equality query would still match.
    let cases: [(&str, Bson, Bson); 4] = [
        ("text", Bson::from("x"), Bson::Array(vec!["x".into(), "y".into()])),
        ("list", Bson::Array(vec![1.into(), 2.into()]), Bson::Array(vec![Bson::Array(vec![1.into(), 2.into()]), 3.into()])),
        ("object", Bson::Document(doc! { "k": 1 }), Bson::Array(vec![Bson::Document(doc! { "k": 1 })])),
        ("nothing", Bson::Null, Bson::Array(vec![Bson::Null])),
    ];
    for (name, port) in SERVERS {
        let client = client(&admin_uri(port), None).await;
        let database = client.database(db);
        database.drop().await.unwrap();
        let other = database.collection::<Document>("fields");
        let id = connect(&manager, config(port, json!({})), PASSWORD).await.unwrap();
        for (index, (field, loaded, theirs)) in cases.iter().enumerate() {
            let key = index as i32;
            other.insert_one(doc! { "_id": key, *field: loaded.clone() }).await.unwrap();
            let edit = one_edit(db, "fields", key, json!([{ "op": "set", "path": [field], "original": pv(loaded.clone()), "value": pv("mine") }]));
            other.update_one(doc! { "_id": key }, doc! { "$set": { *field: theirs.clone() } }).await.unwrap();
            let report = QueryEngine::mongo_apply_changes(&manager, &id, &edit).await.unwrap();
            assert_eq!(statuses(&report), [EditStatus::Conflict], "{name} {field}");
            assert_eq!(stored(&client, db, "fields", key).await.unwrap().get(*field), Some(theirs), "{name} {field}: their array stays");
        }
        manager.disconnect(&id).await.unwrap();
    }
}

#[tokio::test]
#[ignore = "requires the smoke Compose stack"]
async fn top_level_names_with_dots_are_edited_from_mongodb_5_and_refused_on_4_4() {
    let manager = ConnectionManager::new();
    let db = "sqlmate_odd_names";
    for (name, port) in SERVERS {
        let client = client(&admin_uri(port), None).await;
        let database = client.database(db);
        database.drop().await.unwrap();
        database.run_command(doc! { "insert": "odd", "documents": [{ "_id": 1, "a.b": 1, "plain": 1 }] }).await.unwrap();
        let id = connect(&manager, config(port, json!({})), PASSWORD).await.unwrap();
        let set = one_edit(db, "odd", 1, json!([
            { "op": "set", "path": ["a.b"], "original": pv(1), "value": pv(2) },
            { "op": "set", "path": ["x.y"], "value": pv(3) },
            { "op": "set", "path": ["plain"], "original": pv(1), "value": pv(4) },
        ]));
        let applied = QueryEngine::mongo_apply_changes(&manager, &id, &set).await;
        if name == "MongoDB 4.4" {
            assert_eq!(applied.unwrap_err().to_string(), "Field names with . or $ can only be edited on MongoDB 5.0 and newer.");
            assert_eq!(stored(&client, db, "odd", 1).await.unwrap(), doc! { "_id": 1, "a.b": 1, "plain": 1 });
        } else {
            assert_eq!(statuses(&applied.unwrap()), [EditStatus::Applied], "{name}");
            assert_eq!(stored(&client, db, "odd", 1).await.unwrap(), doc! { "_id": 1, "a.b": 2, "plain": 4, "x.y": 3 }, "{name}");
            // The guard on a dotted name works through $expr: a change meanwhile is a conflict.
            database.run_command(doc! { "update": "odd", "updates": [{ "q": { "_id": 1 }, "u": [{ "$replaceWith": { "$setField": { "field": "a.b", "input": "$$ROOT", "value": 9 } } }] }] }).await.unwrap();
            let again = one_edit(db, "odd", 1, json!([{ "op": "set", "path": ["a.b"], "original": pv(2), "value": pv(5) }]));
            assert_eq!(statuses(&QueryEngine::mongo_apply_changes(&manager, &id, &again).await.unwrap()), [EditStatus::Conflict], "{name}");
        }
        manager.disconnect(&id).await.unwrap();
    }
}

#[tokio::test]
#[ignore = "requires the smoke Compose stack"]
async fn server_refusals_are_reported_per_document_and_the_rest_still_saves_on_every_server() {
    let manager = ConnectionManager::new();
    let db = "sqlmate_refusals";
    for (name, port) in SERVERS {
        let client = client(&admin_uri(port), None).await;
        let database = client.database(db);
        database.drop().await.unwrap();
        let schema = doc! { "$jsonSchema": { "bsonType": "object", "properties": { "qty": { "bsonType": "int" } } } };
        database.run_command(doc! { "create": "checked", "validator": schema }).await.unwrap();
        database.collection::<Document>("checked").insert_many([doc! { "_id": 1, "qty": 1 }, doc! { "_id": 2, "qty": 2 }]).await.unwrap();
        database.run_command(doc! { "create": "log", "capped": true, "size": 8192 }).await.unwrap();
        database.collection::<Document>("log").insert_one(doc! { "_id": 1, "s": "aa" }).await.unwrap();
        let id = connect(&manager, config(port, json!({})), PASSWORD).await.unwrap();

        let set = change_set(db, "checked", json!({ "edits": [
            { "id": pid(1), "changes": [{ "op": "set", "path": ["qty"], "original": pv(1), "value": pv("many") }] },
            { "id": pid(2), "changes": [{ "op": "set", "path": ["qty"], "original": pv(2), "value": pv(3) }] },
        ] }));
        let report = QueryEngine::mongo_apply_changes(&manager, &id, &set).await.unwrap();
        assert_eq!(statuses(&report), [EditStatus::Failed, EditStatus::Applied], "{name}: {report:?}");
        let message = report.edits[0].message.as_deref().unwrap();
        assert!(message.contains("Document failed validation"), "{name}: {message}");
        if name != "MongoDB 4.4" {
            assert!(message.contains("qty") && message.contains('\n'), "{name}: the server's details are shown: {message}");
        }
        assert_eq!(stored(&client, db, "checked", 1).await.unwrap(), doc! { "_id": 1, "qty": 1 }, "{name}");
        assert_eq!(stored(&client, db, "checked", 2).await.unwrap(), doc! { "_id": 2, "qty": 3 }, "{name}");

        // A capped document may change size from MongoDB 6.0.
        let grow = one_edit(db, "log", 1, json!([{ "op": "set", "path": ["s"], "original": pv("aa"), "value": pv("aaaa") }]));
        let review = QueryEngine::mongo_plan_changes(&manager, &id, &grow).await.unwrap();
        let report = QueryEngine::mongo_apply_changes(&manager, &id, &grow).await.unwrap();
        if name == "MongoDB 4.4" {
            assert_eq!(review.warnings, ["MongoDB 4.4 and 5.0 refuse changes that alter a capped document's size."]);
            assert_eq!(statuses(&report), [EditStatus::Failed]);
            assert!(report.edits[0].message.as_deref().unwrap().starts_with("Cannot change the size of a document in a capped collection"));
        } else {
            assert!(review.warnings.is_empty(), "{name}");
            assert_eq!(statuses(&report), [EditStatus::Applied], "{name}");
        }
        let same = one_edit(db, "log", 1, json!([{ "op": "set", "path": ["s"], "original": pv(stored(&client, db, "log", 1).await.unwrap().get_str("s").unwrap()), "value": pv("bb") }]));
        assert_eq!(statuses(&QueryEngine::mongo_apply_changes(&manager, &id, &same).await.unwrap()), [EditStatus::Applied], "{name}");
        manager.disconnect(&id).await.unwrap();
    }
}

#[tokio::test]
#[ignore = "requires the smoke Compose stack"]
async fn inserts_report_their_ids_and_deletes_go_through_in_chunks_on_every_server() {
    let manager = ConnectionManager::new();
    let db = "sqlmate_inserts";
    for (name, port) in SERVERS {
        let client = client(&admin_uri(port), None).await;
        let database = client.database(db);
        database.drop().await.unwrap();
        database.run_command(doc! { "create": "people" }).await.unwrap();
        let id = connect(&manager, config(port, json!({})), PASSWORD).await.unwrap();

        let set = change_set(db, "people", json!({ "inserts": [packed(doc! { "name": "no id", "n": 1 }).0, packed(doc! { "_id": "k", "name": "with id" }).0] }));
        let report = QueryEngine::mongo_apply_changes(&manager, &id, &set).await.unwrap();
        let ids = inserted_ids(&report);
        assert!(matches!(ids[0], Bson::ObjectId(_)) && ids[1] == Bson::from("k"), "{name}: {ids:?}");
        let first = stored(&client, db, "people", ids[0].clone()).await.unwrap();
        assert_eq!(first.keys().collect::<Vec<_>>(), ["_id", "name", "n"], "{name}");

        // Ordered: a duplicate stops the inserts after it and names the key.
        let set = change_set(db, "people", json!({ "inserts": [packed(doc! { "_id": "z" }).0, packed(doc! { "_id": "k" }).0, packed(doc! { "_id": "y" }).0] }));
        let report = QueryEngine::mongo_apply_changes(&manager, &id, &set).await.unwrap();
        assert_eq!(inserted_ids(&report), [Bson::from("z")], "{name}");
        assert!(report.failures[0].contains("duplicate key") && report.failures[0].contains("\"k\""), "{name}: {:?}", report.failures);
        assert!(stored(&client, db, "people", "y").await.is_none(), "{name}");

        let many: Vec<Document> = (0..2_500).map(|n| doc! { "_id": n }).collect();
        database.collection::<Document>("bulk").insert_many(many).await.unwrap();
        let deletes: Vec<Value> = (0..2_500).map(|n| json!({ "id": pid(n) })).collect();
        let report = QueryEngine::mongo_apply_changes(&manager, &id, &change_set(db, "bulk", json!({ "deletes": deletes }))).await.unwrap();
        assert_eq!(report.deleted, 2_500, "{name}");
        assert_eq!(count(&client, db, "bulk").await, 0, "{name}");
        manager.disconnect(&id).await.unwrap();
    }
}

#[tokio::test]
#[ignore = "requires the smoke Compose stack"]
async fn views_are_refused_and_time_series_answer_only_when_attempted_on_every_server() {
    let manager = ConnectionManager::new();
    let db = "sqlmate_kinds";
    for (name, port) in SERVERS {
        let client = client(&admin_uri(port), None).await;
        fill(&client, db, has_time_series(name)).await;
        let id = connect(&manager, config(port, json!({})), PASSWORD).await.unwrap();
        let view = one_edit(db, "recent", 1, json!([{ "op": "set", "path": ["n"], "original": pv(1), "value": pv(2) }]));
        assert_eq!(QueryEngine::mongo_apply_changes(&manager, &id, &view).await.unwrap_err().to_string(), "Views are read-only.", "{name}");
        if has_time_series(name) {
            let metrics = client.database(db).collection::<Document>("metrics");
            let loaded = metrics.find_one(doc! {}).await.unwrap().unwrap();
            let key = loaded.get("_id").unwrap().clone();
            let meta = one_edit(db, "metrics", key.clone(), json!([{ "op": "set", "path": ["m"], "original": pv(1), "value": pv(2) }]));
            let refused = QueryEngine::mongo_apply_changes(&manager, &id, &meta).await.unwrap_err().to_string();
            assert_eq!(refused, "Time-series collections are read-only. Use Attempt edit to insert or delete documents.", "{name}");
            let attempt = |mut set: DocChangeSet| {
                set.attempt = true;
                set
            };
            let measurement = one_edit(db, "metrics", key.clone(), json!([{ "op": "set", "path": ["v"], "original": pv(1), "value": pv(5) }]));
            let insert = change_set(db, "metrics", json!({ "inserts": [packed(doc! { "t": DateTime::now(), "m": 3, "v": 3 }).0] }));
            let delete = change_set(db, "metrics", json!({ "deletes": [{ "id": pid(key.clone()) }] }));
            // 7.0, 8.0 and 9.0 refuse an update unless it filters on the metaField alone, so an edit
            // found by _id fails whatever it changes. The planner refuses edits before sending
            // anything; inserts and deletes by _id go through.
            for set in [meta, measurement] {
                let refused = QueryEngine::mongo_apply_changes(&manager, &id, &attempt(set)).await.unwrap_err().to_string();
                assert!(refused.starts_with("Time-series documents cannot be changed here"), "{name}: {refused}");
            }
            let error = metrics.update_many(doc! { "_id": key.clone() }, doc! { "$set": { "v": 5 } }).await.unwrap_err().to_string();
            assert!(error.contains("not the metaField 'm'"), "{name}: the server still refuses updates by _id: {error}");
            let report = QueryEngine::mongo_apply_changes(&manager, &id, &attempt(insert)).await.unwrap();
            assert_eq!((report.inserted.len(), report.failures.len()), (1, 0), "{name}");
            let report = QueryEngine::mongo_apply_changes(&manager, &id, &attempt(delete)).await.unwrap();
            assert_eq!((report.deleted, report.failures.len()), (1, 0), "{name}");
            assert_eq!(count(&client, db, "metrics").await, 1, "{name}: the one inserted is left");
        }
        manager.disconnect(&id).await.unwrap();
    }
}

// The console (Plan 7).

/// A console statement as the interface sends it, each argument packed as `{v: value}`.
fn call(collection: Option<&str>, method: &str, args: Vec<Bson>, chain: Vec<(&str, Vec<Bson>)>) -> Value {
    let pack = |args: Vec<Bson>| args.into_iter().map(pv).collect::<Vec<_>>();
    let chain: Vec<Value> = chain.into_iter().map(|(method, args)| json!({ "method": method, "args": pack(args) })).collect();
    json!({ "kind": "call", "db": null, "collection": collection, "method": method, "args": pack(args), "chain": chain })
}

/// `db.<collection>.<method>(args)`.
fn on(collection: &str, method: &str, args: Vec<Bson>) -> Value {
    call(Some(collection), method, args, vec![])
}

fn bson(value: Document) -> Bson {
    Bson::Document(value)
}

/// One console tab on one server, in its own database.
struct Shell {
    name: &'static str,
    manager: ConnectionManager,
    policy: ExecutionPolicy,
    active: Queries,
    id: Uuid,
    tab: Uuid,
    db: String,
}

/// A console reply: its header, then the documents it shows.
type Reply = (Document, Vec<Document>);

impl Shell {
    async fn open(name: &'static str, port: u16, db: &str) -> Self {
        let manager = ConnectionManager::new();
        let id = connect(&manager, config(port, json!({})), PASSWORD).await.unwrap();
        Shell { name, manager, policy: ExecutionPolicy::default(), active: Queries::default(), id, tab: Uuid::new_v4(), db: db.into() }
    }

    fn request(&self, statement: Value) -> ConsoleRequest {
        ConsoleRequest { tab_id: self.tab, query_id: Uuid::new_v4(), db: self.db.clone(), statement }
    }

    async fn send(&self, request: &ConsoleRequest, token: Option<Uuid>) -> Result<Reply, String> {
        let bytes = QueryEngine::run_mongo_statement(&self.manager, &self.policy, &self.active, self.id, request, token).await?;
        let mut docs = frames(&bytes);
        let header = docs.remove(0);
        Ok((header, docs))
    }

    async fn run(&self, statement: Value) -> Result<Reply, String> {
        self.send(&self.request(statement), None).await
    }

    /// Runs a statement that must succeed, naming the server if it does not.
    async fn ok(&self, statement: Value) -> Reply {
        let shown = statement.to_string();
        self.run(statement).await.unwrap_or_else(|error| panic!("{}: {shown}: {error}", self.name))
    }

    async fn more(&self) -> Result<Reply, String> {
        let bytes = QueryEngine::mongo_more(&self.manager, &self.active, self.id, self.tab, Uuid::new_v4()).await?;
        let mut docs = frames(&bytes);
        let header = docs.remove(0);
        Ok((header, docs))
    }

    /// The `value` of a `value` reply.
    async fn value(&self, statement: Value) -> Bson {
        let (header, _) = self.ok(statement).await;
        assert_eq!(header.get_str("kind").ok(), Some("value"), "{}: {header}", self.name);
        header.get("value").cloned().unwrap()
    }

    /// The `result` of a `write` reply.
    async fn written(&self, statement: Value) -> Document {
        let (header, _) = self.ok(statement).await;
        assert_eq!(header.get_str("kind").ok(), Some("write"), "{}: {header}", self.name);
        header.get_document("result").unwrap().clone()
    }

    /// The server's own reply to a command.
    async fn reply(&self, statement: Value) -> Document {
        let (header, mut docs) = self.ok(statement).await;
        assert_eq!((header.get_str("kind").ok(), docs.len()), (Some("reply"), 1), "{}: {header}", self.name);
        docs.remove(0)
    }

    async fn mode(&self, mode: SafetyMode) {
        self.manager.set_safety_mode(&self.id, mode).await.unwrap();
    }

    /// An approval for exactly this statement on this tab's database, as Alert mode's dialog gives.
    async fn approve(&self, statement: &Value) -> Uuid {
        let operation = Operation::MongoStatement(json!({ "db": self.db, "statement": statement }));
        self.policy.prepare(SafetyMode::Alert, self.id, "", operation).await.unwrap()
    }
}

fn ids_of(docs: &[Document]) -> Vec<i32> {
    docs.iter().map(|doc| doc.get_i32("_id").unwrap()).collect()
}

const MORE: &str = "There is nothing more to show. Run a find or aggregate first.";

#[tokio::test]
#[ignore = "requires the smoke Compose stack"]
async fn console_reads_answer_as_mongosh_does_on_every_server() {
    let db = "sqlmate_console_reads";
    let checks = SERVERS.map(|(name, port)| async move {
        let client = client(&admin_uri(port), None).await;
        let database = client.database(db);
        database.drop().await.unwrap();
        let items = (0..120).map(|i| doc! { "_id": i, "n": i, "tag": if i % 2 == 0 { "even" } else { "odd" } });
        database.collection::<Document>("items").insert_many(items).await.unwrap();
        database.run_command(doc! { "createIndexes": "items", "indexes": [{ "key": { "n": 1 }, "name": "n_1" }] }).await.unwrap();
        let shell = Shell::open(name, port, db).await;

        // find with a chain: 50 at a time, More for the rest, then nothing.
        let chain = vec![("sort", vec![bson(doc! { "n": -1 })]), ("limit", vec![Bson::Int32(60)])];
        let (header, docs) = shell.ok(call(Some("items"), "find", vec![bson(doc! { "tag": "even" }), bson(doc! { "n": 1 })], chain)).await;
        assert_eq!((header.get_str("kind").ok(), header.get_bool("more").ok()), (Some("documents"), Some(true)), "{name}: {header}");
        assert_eq!(docs.len(), 50, "{name}");
        assert_eq!(docs[0], doc! { "_id": 118, "n": 118 }, "{name}: the projection and sort apply");
        let (header, docs) = shell.more().await.unwrap();
        assert_eq!((header.get_bool("more").ok(), docs.len()), (Some(false), 10), "{name}");
        assert_eq!(docs.last().unwrap().get_i32("_id").ok(), Some(0), "{name}");
        assert_eq!(shell.more().await.unwrap_err(), MORE, "{name}");

        // `it` is More typed in the console; a new find replaces the open one.
        shell.ok(on("items", "find", vec![])).await;
        let (_, docs) = shell.ok(on("items", "find", vec![bson(doc! { "n": { "$gte": 10 } })])).await;
        assert_eq!(ids_of(&docs)[0], 10, "{name}");
        let (header, docs) = shell.ok(json!({ "kind": "it" })).await;
        assert_eq!((header.get_bool("more").ok(), ids_of(&docs)[0], docs.len()), (Some(true), 60, 50), "{name}");
        let (header, docs) = shell.ok(json!({ "kind": "it" })).await;
        assert_eq!((header.get_bool("more").ok(), docs.len()), (Some(false), 10), "{name}");
        assert_eq!(shell.run(json!({ "kind": "it" })).await.unwrap_err(), MORE, "{name}");
        let (header, docs) = shell.ok(call(Some("items"), "find", vec![], vec![("limit", vec![Bson::Int32(50)])])).await;
        assert_eq!((header.get_bool("more").ok(), docs.len()), (Some(false), 50), "{name}: exactly one batch leaves nothing for More");
        // A negative limit is one batch of that many, as in mongosh.
        let (header, docs) = shell.ok(call(Some("items"), "find", vec![], vec![("limit", vec![Bson::Int32(-5)])])).await;
        assert_eq!((header.get_bool("more").ok(), docs.len()), (Some(false), 5), "{name}");

        let (_, docs) = shell.ok(on("items", "findOne", vec![bson(doc! { "n": 7 })])).await;
        assert_eq!(docs, [doc! { "_id": 7, "n": 7, "tag": "odd" }], "{name}");

        // A batch stops short of 16 MiB; the document past it comes with More.
        let big = "x".repeat(7 << 20);
        database.collection::<Document>("big").insert_many((0..3).map(|i| doc! { "_id": i, "s": &big })).await.unwrap();
        let (header, docs) = shell.ok(on("big", "find", vec![])).await;
        assert_eq!((header.get_bool("more").ok(), ids_of(&docs)), (Some(true), vec![0, 1]), "{name}");
        let (header, docs) = shell.more().await.unwrap();
        assert_eq!((header.get_bool("more").ok(), ids_of(&docs)), (Some(false), vec![2]), "{name}");
        assert_eq!(shell.ok(on("items", "findOne", vec![bson(doc! { "n": 999 })])).await.1, [], "{name}");

        assert_eq!(shell.value(on("items", "countDocuments", vec![bson(doc! { "tag": "odd" })])).await, Bson::Int32(60), "{name}");
        assert_eq!(shell.value(on("items", "countDocuments", vec![bson(doc! { "tag": "none" })])).await, Bson::Int32(0), "{name}");
        let skipped = on("items", "countDocuments", vec![bson(doc! {}), bson(doc! { "skip": 10, "limit": 5 })]);
        assert_eq!(shell.value(skipped).await, Bson::Int32(5), "{name}");
        assert_eq!(shell.value(on("items", "estimatedDocumentCount", vec![])).await, Bson::Int32(120), "{name}");
        let Bson::Array(mut tags) = shell.value(on("items", "distinct", vec![Bson::String("tag".into())])).await else { panic!("{name}") };
        tags.sort_by_key(|tag| tag.to_string());
        assert_eq!(tags, [Bson::String("even".into()), Bson::String("odd".into())], "{name}");

        let pipeline = Bson::Array(vec![bson(doc! { "$group": { "_id": "$tag", "total": { "$sum": "$n" } } }), bson(doc! { "$sort": { "_id": 1 } })]);
        let (_, docs) = shell.ok(on("items", "aggregate", vec![pipeline])).await;
        assert_eq!(docs, [doc! { "_id": "even", "total": 3540 }, doc! { "_id": "odd", "total": 3600 }], "{name}");
        let (_, docs) = shell.ok(on("items", "getIndexes", vec![])).await;
        let names: Vec<&str> = docs.iter().map(|index| index.get_str("name").unwrap()).collect();
        assert_eq!(names, ["_id_", "n_1"], "{name}");
        let (_, docs) = shell.ok(on("items", "stats", vec![])).await;
        assert_eq!(docs[0].get_document("storageStats").unwrap().get("count").and_then(Bson::as_i32), Some(120), "{name}: {docs:?}");

        let (_, docs) = shell.ok(json!({ "kind": "showDbs" })).await;
        assert!(docs.iter().any(|found| found.get_str("name").ok() == Some(db)), "{name}: {docs:?}");
        let (_, docs) = shell.ok(json!({ "kind": "showCollections" })).await;
        assert_eq!(docs, [doc! { "name": "big", "type": "collection" }, doc! { "name": "items", "type": "collection" }], "{name}");
        let (header, _) = shell.ok(json!({ "kind": "use", "db": "sqlmate_elsewhere" })).await;
        assert_eq!((header.get_str("kind").ok(), header.get_str("db").ok()), (Some("use"), Some("sqlmate_elsewhere")), "{name}");
        let mut other = on("items", "countDocuments", vec![]);
        other["db"] = json!("sqlmate_elsewhere");
        assert_eq!(shell.value(other).await, Bson::Int32(0), "{name}: getSiblingDB reads the database it names");

        assert_eq!(shell.reply(call(None, "runCommand", vec![bson(doc! { "count": "items" })], vec![])).await.get_i32("n").ok(), Some(120), "{name}");
        let listed = shell.reply(call(None, "adminCommand", vec![bson(doc! { "listDatabases": 1, "nameOnly": true })], vec![])).await;
        assert!(listed.get_array("databases").is_ok(), "{name}: {listed}");
        let error = shell.run(call(None, "runCommand", vec![bson(doc! { "sqlmateNoSuchCommand": 1 })], vec![])).await.unwrap_err();
        assert!(error.starts_with("CommandNotFound (59): "), "{name}: {error}");
        let error = shell.run(on("items", "mapReduce", vec![])).await.unwrap_err();
        assert!(error.starts_with("db.items.mapReduce is not supported."), "{name}: {error}");
        database.drop().await.unwrap();
        shell.manager.disconnect(&shell.id).await.unwrap();
    });
    futures::future::join_all(checks).await;
}

#[tokio::test]
#[ignore = "requires the smoke Compose stack"]
async fn console_writes_answer_with_their_counts_and_ids_on_every_server() {
    let db = "sqlmate_console_writes";
    let checks = SERVERS.map(|(name, port)| async move {
        let client = client(&admin_uri(port), None).await;
        client.database(db).drop().await.unwrap();
        let shell = Shell::open(name, port, db).await;
        let stored = |id: Bson| stored(&client, db, "items", id);

        assert_eq!(shell.written(on("items", "insertOne", vec![bson(doc! { "_id": 1, "a": 1 })])).await, doc! { "acknowledged": true, "insertedId": 1 }, "{name}");
        let made = shell.written(on("items", "insertOne", vec![bson(doc! { "a": 2 })])).await;
        let id = made.get("insertedId").cloned().unwrap();
        assert!(matches!(id, Bson::ObjectId(_)), "{name}: {made}");
        assert_eq!(stored(id.clone()).await.unwrap().get_i32("a").ok(), Some(2), "{name}");
        let many = shell.written(on("items", "insertMany", vec![Bson::Array(vec![bson(doc! { "_id": 2 }), bson(doc! { "_id": 3 })])])).await;
        assert_eq!(many, doc! { "acknowledged": true, "insertedIds": { "0": 2, "1": 3 } }, "{name}");
        let duplicate = Bson::Array(vec![bson(doc! { "_id": 4 }), bson(doc! { "_id": 1 }), bson(doc! { "_id": 5 })]);
        let error = shell.run(on("items", "insertMany", vec![duplicate])).await.unwrap_err();
        assert!(error.contains("E11000") && error.ends_with("\n1 of 3 documents were inserted before this error."), "{name}: {error}");
        assert_eq!((stored(Bson::Int32(4)).await.is_some(), stored(Bson::Int32(5)).await.is_none()), (true, true), "{name}");

        let update = on("items", "updateOne", vec![bson(doc! { "_id": 1 }), bson(doc! { "$set": { "a": 10 } })]);
        assert_eq!(shell.written(update).await, doc! { "acknowledged": true, "matchedCount": 1_i64, "modifiedCount": 1_i64, "upsertedCount": 0_i64 }, "{name}");
        let everything = on("items", "updateMany", vec![bson(doc! {}), bson(doc! { "$inc": { "b": 1 } })]);
        let result = shell.written(everything).await;
        assert_eq!((result.get_i64("matchedCount").ok(), result.get_i64("modifiedCount").ok()), (Some(5), Some(5)), "{name}: {result}");
        let upsert = on("items", "updateOne", vec![bson(doc! { "_id": 99 }), bson(doc! { "$set": { "a": 1 } }), bson(doc! { "upsert": true })]);
        let result = shell.written(upsert).await;
        assert_eq!((result.get_i64("matchedCount").ok(), result.get_i64("upsertedCount").ok(), result.get("upsertedId")), (Some(0), Some(1), Some(&Bson::Int32(99))), "{name}: {result}");
        let error = shell.run(on("items", "updateOne", vec![bson(doc! { "_id": 1 }), bson(doc! { "a": 1 })])).await.unwrap_err();
        assert!(error.starts_with("updateOne takes update operators"), "{name}: {error}");
        let replace = on("items", "replaceOne", vec![bson(doc! { "_id": 2 }), bson(doc! { "r": true })]);
        assert_eq!(shell.written(replace).await.get_i64("modifiedCount").ok(), Some(1), "{name}");
        assert_eq!(stored(Bson::Int32(2)).await, Some(doc! { "_id": 2, "r": true }), "{name}");

        let before = on("items", "findOneAndUpdate", vec![bson(doc! { "_id": 3 }), bson(doc! { "$set": { "f": 1 } })]);
        assert_eq!(shell.value(before).await, bson(doc! { "_id": 3, "b": 1 }), "{name}");
        let after = on("items", "findOneAndUpdate", vec![bson(doc! { "_id": 3 }), bson(doc! { "$set": { "f": 2 } }), bson(doc! { "returnDocument": "after" })]);
        assert_eq!(shell.value(after).await, bson(doc! { "_id": 3, "b": 1, "f": 2 }), "{name}");
        let replaced = on("items", "findOneAndReplace", vec![bson(doc! { "_id": 3 }), bson(doc! { "g": 1 }), bson(doc! { "returnNewDocument": true })]);
        assert_eq!(shell.value(replaced).await, bson(doc! { "_id": 3, "g": 1 }), "{name}");
        assert_eq!(shell.value(on("items", "findOneAndDelete", vec![bson(doc! { "_id": 3 })])).await, bson(doc! { "_id": 3, "g": 1 }), "{name}");
        assert_eq!(shell.value(on("items", "findOneAndDelete", vec![bson(doc! { "_id": 3 })])).await, Bson::Null, "{name}");

        assert_eq!(shell.written(on("items", "deleteOne", vec![bson(doc! { "_id": 99 })])).await, doc! { "acknowledged": true, "deletedCount": 1_i64 }, "{name}");
        assert_eq!(shell.written(on("items", "deleteMany", vec![bson(doc! { "b": 1 })])).await.get_i64("deletedCount").ok(), Some(3), "{name}");

        assert_eq!(shell.value(on("items", "createIndex", vec![bson(doc! { "a": 1 })])).await, Bson::String("a_1".into()), "{name}");
        let both = on("items", "createIndexes", vec![Bson::Array(vec![bson(doc! { "b": 1 }), bson(doc! { "c": -1 })])]);
        assert_eq!(shell.value(both).await, Bson::Array(vec![Bson::String("b_1".into()), Bson::String("c_-1".into())]), "{name}");
        assert_eq!(index_names(&client, db, "items").await, ["_id_", "a_1", "b_1", "c_-1"], "{name}");
        assert_eq!(shell.reply(on("items", "dropIndex", vec![Bson::String("a_1".into())])).await.get_f64("ok").ok(), Some(1.0), "{name}");
        shell.reply(on("items", "dropIndexes", vec![])).await;
        assert_eq!(index_names(&client, db, "items").await, ["_id_"], "{name}");

        shell.reply(call(None, "createCollection", vec![Bson::String("made".into())], vec![])).await;
        shell.reply(on("made", "renameCollection", vec![Bson::String("renamed".into())])).await;
        let names = client.database(db).list_collection_names().await.unwrap();
        assert!(names.contains(&"renamed".to_string()) && !names.contains(&"made".to_string()), "{name}: {names:?}");
        shell.reply(on("renamed", "drop", vec![])).await;
        let inserted = shell.reply(call(None, "runCommand", vec![bson(doc! { "insert": "items", "documents": [{ "_id": 50 }] })], vec![])).await;
        assert_eq!(inserted.get_i32("n").ok(), Some(1), "{name}: {inserted}");
        shell.reply(call(None, "dropDatabase", vec![], vec![])).await;
        assert!(!client.list_database_names().await.unwrap().contains(&db.to_string()), "{name}");
        shell.manager.disconnect(&shell.id).await.unwrap();
    });
    futures::future::join_all(checks).await;
}

#[tokio::test]
#[ignore = "requires the smoke Compose stack"]
async fn bulk_write_runs_in_order_and_stops_at_the_first_error_on_every_server() {
    let db = "sqlmate_console_bulk";
    let checks = SERVERS.map(|(name, port)| async move {
        let client = client(&admin_uri(port), None).await;
        client.database(db).drop().await.unwrap();
        let shell = Shell::open(name, port, db).await;
        let operations = |items: Vec<Document>| Bson::Array(items.into_iter().map(Bson::Document).collect());

        let fine = operations(vec![
            doc! { "insertOne": { "document": { "_id": 1 } } },
            doc! { "insertOne": { "document": { "_id": 2 } } },
            doc! { "updateMany": { "filter": {}, "update": { "$set": { "z": 1 } } } },
            doc! { "replaceOne": { "filter": { "_id": 2 }, "replacement": { "y": 1 } } },
            doc! { "updateOne": { "filter": { "_id": 7 }, "update": { "$set": { "a": 1 } }, "upsert": true } },
            doc! { "deleteMany": { "filter": { "_id": 7 } } },
        ]);
        let result = shell.written(on("items", "bulkWrite", vec![fine])).await;
        let expected = doc! {
            "acknowledged": true, "insertedCount": 2_i64, "matchedCount": 3_i64, "modifiedCount": 3_i64, "deletedCount": 1_i64,
            "upsertedCount": 1_i64, "insertedIds": { "0": 1, "1": 2 }, "upsertedIds": { "4": 7 },
        };
        assert_eq!(result, expected, "{name}");

        let failing = operations(vec![
            doc! { "insertOne": { "document": { "_id": 3 } } },
            doc! { "updateOne": { "filter": { "_id": 3 }, "update": { "$set": { "a": 1 } } } },
            doc! { "insertOne": { "document": { "_id": 3 } } },
            doc! { "deleteOne": { "filter": { "_id": 3 } } },
        ]);
        let error = shell.run(on("items", "bulkWrite", vec![failing])).await.unwrap_err();
        assert!(error.starts_with("Operation 3 of 4 (insertOne) failed: E11000"), "{name}: {error}");
        assert!(error.ends_with("\nWritten before it: 1 inserted, 1 matched, 1 modified, 0 upserted, 0 deleted."), "{name}: {error}");
        assert_eq!(stored(&client, db, "items", 3).await, Some(doc! { "_id": 3, "a": 1 }), "{name}: the delete after the error did not run");

        let unordered = on("items", "bulkWrite", vec![operations(vec![doc! { "deleteOne": { "filter": {} } }]), bson(doc! { "ordered": false })]);
        let error = shell.run(unordered).await.unwrap_err();
        assert!(error.contains("ordered: false is not available"), "{name}: {error}");
        assert_eq!(count(&client, db, "items").await, 3, "{name}");
        client.database(db).drop().await.unwrap();
        shell.manager.disconnect(&shell.id).await.unwrap();
    });
    futures::future::join_all(checks).await;
}

#[tokio::test]
#[ignore = "requires the smoke Compose stack"]
async fn console_writes_follow_the_safety_mode_on_every_server() {
    let db = "sqlmate_console_modes";
    let checks = SERVERS.map(|(name, port)| async move {
        let client = client(&admin_uri(port), None).await;
        client.database(db).drop().await.unwrap();
        let shell = Shell::open(name, port, db).await;
        let insert = |id: i32| on("items", "insertOne", vec![bson(doc! { "_id": id })]);
        let read = on("items", "countDocuments", vec![]);
        let pipeline_out = on("items", "aggregate", vec![Bson::Array(vec![bson(doc! { "$out": "copied" })])]);

        shell.mode(SafetyMode::Safe).await;
        let error = shell.run(insert(1)).await.unwrap_err();
        assert!(error.starts_with("Read-only mode blocks data changes"), "{name}: {error}");
        assert!(shell.run(pipeline_out.clone()).await.unwrap_err().starts_with("Read-only mode"), "{name}: $out is a write");
        assert_eq!(shell.value(read.clone()).await, Bson::Int32(0), "{name}: reads run in Safe mode");

        shell.mode(SafetyMode::Alert).await;
        assert!(shell.run(insert(1)).await.is_err(), "{name}: Alert needs an approval");
        let other = shell.approve(&insert(2)).await;
        assert!(shell.send(&shell.request(insert(1)), Some(other)).await.is_err(), "{name}: an approval is for the statement reviewed");
        let token = shell.approve(&insert(1)).await;
        assert!(shell.send(&shell.request(insert(1)), Some(token)).await.is_ok(), "{name}");
        assert!(shell.send(&shell.request(insert(3)), Some(token)).await.is_err(), "{name}: an approval is used once");
        let mut elsewhere = shell.request(insert(4));
        let token = shell.approve(&insert(4)).await;
        elsewhere.db = "sqlmate_console_other".into();
        assert!(shell.send(&elsewhere, Some(token)).await.is_err(), "{name}: an approval is for the database reviewed");
        assert_eq!(shell.value(read.clone()).await, Bson::Int32(1), "{name}");

        shell.mode(SafetyMode::Silent).await;
        shell.written(insert(5)).await;
        assert_eq!(shell.value(read).await, Bson::Int32(2), "{name}");
        client.database(db).drop().await.unwrap();
        shell.manager.disconnect(&shell.id).await.unwrap();
    });
    futures::future::join_all(checks).await;
}

/// The server's idle cursor a console statement left open, by its comment.
async fn idle_cursor(client: &Client, query_id: Uuid) -> Option<i64> {
    let pipeline = [
        doc! { "$currentOp": { "idleCursors": true } },
        doc! { "$match": { "type": "idleCursor", "cursor.originatingCommand.comment": format!("sqlmate:{query_id}") } },
    ];
    let ops: Vec<Document> = client.database("admin").aggregate(pipeline).await.unwrap().try_collect().await.unwrap();
    ops.first().map(|op| op.get_document("cursor").unwrap().get_i64("cursorId").unwrap())
}

async fn until_gone(client: &Client, query_id: Uuid) -> usize {
    let mut left = running(client, query_id).await;
    for _ in 0..100 {
        if left == 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
        left = running(client, query_id).await;
    }
    left
}

#[tokio::test]
#[ignore = "requires the smoke Compose stack"]
async fn stop_ends_a_slow_console_statement_on_the_server_on_every_server() {
    let db = "sqlmate_console_stop";
    let checks = SERVERS.map(|(name, port)| async move {
        let client = client(&admin_uri(port), None).await;
        let database = client.database(db);
        database.drop().await.unwrap();
        database.collection::<Document>("slow").insert_many((0..200).map(|i| doc! { "_id": i })).await.unwrap();
        let shell = Shell::open(name, port, db).await;

        // A slow aggregation, stopped while it runs.
        let sleepy = doc! { "$match": { "$expr": { "$function": { "body": "function() { sleep(50); return true; }", "args": [], "lang": "js" } } } };
        let request = shell.request(on("slow", "aggregate", vec![Bson::Array(vec![bson(sleepy.clone())])]));
        let stop = async {
            until_running(&client, request.query_id).await;
            shell.active.lock().await.remove(&request.query_id).unwrap().cancel();
        };
        let (result, ()) = tokio::join!(shell.send(&request, None), stop);
        assert_eq!(result.unwrap_err(), "Cancelled", "{name}");
        assert_eq!(until_gone(&client, request.query_id).await, 0, "{name}: the aggregation still runs on the server");

        // Each statement carries SQLMate's comment, so killOp finds it without the connection closing.
        let request = shell.request(on("slow", "aggregate", vec![Bson::Array(vec![bson(sleepy.clone())])]));
        let kill = async {
            until_running(&client, request.query_id).await;
            shell.manager.document_driver(&shell.id).await.unwrap().kill(request.query_id).await.unwrap();
        };
        let (result, ()) = tokio::join!(shell.send(&request, None), kill);
        let error = result.unwrap_err();
        assert!(error.starts_with("Interrupted (11601): "), "{name}: {error}");

        // More, stopped while the next documents are read: the first 51 come at once, the rest slowly.
        let lazy = doc! { "$where": "this._id < 51 || sleep(100) || true" };
        let chain = vec![("sort", vec![bson(doc! { "_id": 1 })]), ("batchSize", vec![Bson::Int32(51)])];
        let find = shell.request(call(Some("slow"), "find", vec![bson(lazy.clone())], chain.clone()));
        let (header, docs) = shell.send(&find, None).await.unwrap();
        assert_eq!((header.get_bool("more").ok(), docs.len()), (Some(true), 50), "{name}");
        let more_id = Uuid::new_v4();
        let stop = async {
            // A find's later batches carry its comment.
            until_running(&client, find.query_id).await;
            shell.active.lock().await.remove(&more_id).unwrap().cancel();
        };
        let more = QueryEngine::mongo_more(&shell.manager, &shell.active, shell.id, shell.tab, more_id);
        let (result, ()) = tokio::join!(more, stop);
        assert_eq!(result.unwrap_err(), "Cancelled", "{name}");
        assert_eq!(until_gone(&client, find.query_id).await, 0, "{name}: More still reads on the server");
        assert_eq!(shell.more().await.unwrap_err(), MORE, "{name}: a stopped result is closed");

        // killOp alone finds More too, though its batches carry the statement's comment, not More's.
        let find = shell.request(call(Some("slow"), "find", vec![bson(lazy)], chain));
        shell.send(&find, None).await.unwrap();
        let more_id = Uuid::new_v4();
        let kill = async {
            until_running(&client, find.query_id).await;
            shell.manager.document_driver(&shell.id).await.unwrap().kill(more_id).await.unwrap();
        };
        let more = QueryEngine::mongo_more(&shell.manager, &shell.active, shell.id, shell.tab, more_id);
        let (result, ()) = tokio::join!(more, kill);
        let error = result.unwrap_err();
        assert!(error.starts_with("Interrupted (11601): "), "{name}: {error}");
        database.drop().await.unwrap();
        shell.manager.disconnect(&shell.id).await.unwrap();
    });
    futures::future::join_all(checks).await;
}

#[tokio::test]
#[ignore = "requires the smoke Compose stack"]
async fn an_expired_result_says_so_and_closing_the_tab_closes_it_on_every_server() {
    let db = "sqlmate_console_expired";
    let checks = SERVERS.map(|(name, port)| async move {
        let client = client(&admin_uri(port), None).await;
        let database = client.database(db);
        database.drop().await.unwrap();
        database.collection::<Document>("items").insert_many((0..200).map(|i| doc! { "_id": i })).await.unwrap();
        let shell = Shell::open(name, port, db).await;
        let find = || shell.request(call(Some("items"), "find", vec![], vec![("batchSize", vec![Bson::Int32(51)])]));

        // The server drops the cursor (as it does after 10 idle minutes): More says so.
        let request = find();
        assert_eq!(shell.send(&request, None).await.unwrap().0.get_bool("more").ok(), Some(true), "{name}");
        let cursor = idle_cursor(&client, request.query_id).await.unwrap_or_else(|| panic!("{name}: no idle cursor"));
        database.run_command(doc! { "killCursors": "items", "cursors": [cursor] }).await.unwrap();
        assert_eq!(shell.more().await.unwrap_err(), "The results expired on the server. Run again.", "{name}");
        assert_eq!(shell.more().await.unwrap_err(), MORE, "{name}: the expired result is forgotten");

        // Closing the tab closes its result on the server too.
        let request = find();
        shell.send(&request, None).await.unwrap();
        assert!(idle_cursor(&client, request.query_id).await.is_some(), "{name}");
        shell.manager.close_tab_session(&shell.id, &shell.tab).await;
        assert_eq!(shell.more().await.unwrap_err(), MORE, "{name}");
        let mut open = true;
        for _ in 0..60 {
            open = idle_cursor(&client, request.query_id).await.is_some();
            if !open {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert!(!open, "{name}: the cursor is still open on the server");
        database.drop().await.unwrap();
        shell.manager.disconnect(&shell.id).await.unwrap();
    });
    futures::future::join_all(checks).await;
}

/// 10,000 documents holding every type an export must keep, with fields in an order that is not
/// alphabetical (`address` has `zip` before `city`).
async fn fill_kinds(client: &Client, db: &str) {
    use mongodb::bson::spec::BinarySubtype;
    use mongodb::bson::{Binary, Decimal128, Timestamp};
    let database = client.database(db);
    database.drop().await.unwrap();
    let pattern = Bson::try_from(json!({ "$regularExpression": { "pattern": "^a.*", "options": "i" } })).unwrap();
    let uuid = Binary { subtype: BinarySubtype::Uuid, bytes: Uuid::from_u128(7).as_bytes().to_vec() };
    let docs: Vec<Document> = (0..10_000_i32)
        .map(|n| {
            doc! {
                "_id": n,
                "name": format!("Smith, \"{n}\"\nJr ✓"),
                "long": i64::from(n) * 1_000_000_000,
                "ratio": f64::from(n) / 4.0,
                "price": "12.50".parse::<Decimal128>().unwrap(),
                "when": DateTime::from_millis(1_700_000_000_000 + i64::from(n)),
                "oid": ObjectId::parse_str("65a1b2c3d4e5f60718293a4b").unwrap(),
                "uuid": uuid.clone(),
                "bytes": Binary { subtype: BinarySubtype::Generic, bytes: vec![0, 1, 2, 255] },
                "flag": n % 2 == 0,
                "nothing": Bson::Null,
                "address": { "zip": "411001", "city": "Pune" },
                "tags": ["a", n],
                "pattern": pattern.clone(),
                "stamp": Timestamp { time: 1, increment: n as u32 },
                "low": Bson::MinKey,
            }
        })
        .collect();
    database.collection::<Document>("kinds").insert_many(docs).await.unwrap();
}

fn export_request(db: &str, format: ExportFormat, path: &std::path::Path, query: [Option<Document>; 3], fields: &[&[&str]]) -> ExportRequest {
    let [filter, sort, projection] = query;
    ExportRequest {
        db: db.into(),
        collection: "kinds".into(),
        filter: packed(filter.unwrap_or_default()),
        sort: sort.map(packed),
        projection: projection.map(packed),
        format,
        fields: fields.iter().map(|path| path.iter().map(|name| name.to_string()).collect()).collect(),
        path: path.to_str().unwrap().into(),
        query_id: Uuid::new_v4(),
    }
}

/// Extended JSON read back with bson's own parser, as `mongoimport` would.
fn parsed(value: Value) -> Document {
    match Bson::try_from(value).unwrap() {
        Bson::Document(doc) => doc,
        other => panic!("not a document: {other:?}"),
    }
}

#[tokio::test]
#[ignore = "requires the smoke Compose stack"]
async fn export_writes_every_document_in_each_format_and_reads_back_with_its_types() {
    let manager = ConnectionManager::new();
    let queries = Queries::default();
    let db = "sqlmate_export";
    let dir = tempfile::tempdir().unwrap();
    for (name, port) in SERVERS {
        let client = client(&admin_uri(port), None).await;
        fill_kinds(&client, db).await;
        let stored: Vec<Document> =
            client.database(db).collection("kinds").find(doc! {}).sort(doc! { "_id": 1 }).await.unwrap().try_collect().await.unwrap();
        let id = connect(&manager, config(port, json!({})), PASSWORD).await.unwrap();
        let by_id = [None, Some(doc! { "_id": 1 }), None];

        let json_path = dir.path().join(format!("{port}.json"));
        let request = export_request(db, ExportFormat::Json, &json_path, by_id.clone(), &[]);
        assert_eq!(QueryEngine::mongo_export(&manager, &queries, id, &request).await.unwrap(), 10_000, "{name}");
        let array: Vec<Value> = serde_json::from_str(&std::fs::read_to_string(&json_path).unwrap()).unwrap();
        let read: Vec<Document> = array.into_iter().map(parsed).collect();
        assert!(read == stored, "{name}: the JSON array differs from the collection");

        let lines_path = dir.path().join(format!("{port}.jsonl"));
        let request = export_request(db, ExportFormat::JsonLines, &lines_path, by_id.clone(), &[]);
        assert_eq!(QueryEngine::mongo_export(&manager, &queries, id, &request).await.unwrap(), 10_000, "{name}");
        let text = std::fs::read_to_string(&lines_path).unwrap();
        let read: Vec<Document> = text.lines().map(|line| parsed(serde_json::from_str(line).unwrap())).collect();
        assert!(read == stored, "{name}: the JSON Lines differ from the collection");
        // The text keeps each document's own field order, which serde_json alone would sort.
        let first = text.lines().next().unwrap();
        assert!(first.starts_with(r#"{"_id":{"$numberInt":"0"},"name":"Smith, \"0\"\nJr ✓","long":"#), "{name}: {first}");
        assert!(first.contains(r#""address":{"zip":"411001","city":"Pune"}"#), "{name}: {first}");

        let csv_path = dir.path().join(format!("{port}.csv"));
        let fields: &[&[&str]] = &[&["_id"], &["name"], &["address", "city"], &["tags"], &["when"], &["bytes"]];
        let request = export_request(db, ExportFormat::Csv, &csv_path, by_id.clone(), fields);
        assert_eq!(QueryEngine::mongo_export(&manager, &queries, id, &request).await.unwrap(), 10_000, "{name}");
        let mut reader = csv::Reader::from_path(&csv_path).unwrap();
        assert_eq!(reader.headers().unwrap(), vec!["_id", "name", "address.city", "tags", "when", "bytes"]);
        let rows: Vec<csv::StringRecord> = reader.records().map(Result::unwrap).collect();
        assert_eq!(rows.len(), 10_000, "{name}");
        assert_eq!(&rows[1], vec![
            "1", "Smith, \"1\"\nJr ✓", "Pune", r#"["a",{"$numberInt":"1"}]"#, "2023-11-14T22:13:20.001Z",
            r#"{"$binary":{"base64":"AAEC/w==","subType":"00"}}"#,
        ], "{name}");

        // The tab's filter, sort and projection decide what is written.
        let some_path = dir.path().join(format!("{port}-some.jsonl"));
        let query = [Some(doc! { "_id": { "$lt": 100 } }), Some(doc! { "_id": -1 }), Some(doc! { "name": 1 })];
        let request = export_request(db, ExportFormat::JsonLines, &some_path, query, &[]);
        assert_eq!(QueryEngine::mongo_export(&manager, &queries, id, &request).await.unwrap(), 100, "{name}");
        let first = std::fs::read_to_string(&some_path).unwrap().lines().next().unwrap().to_string();
        assert_eq!(first, r#"{"_id":{"$numberInt":"99"},"name":"Smith, \"99\"\nJr ✓"}"#, "{name}");

        // A refused export leaves no file, and no temporary file next to it.
        let refused = dir.path().join(format!("{port}-refused.csv"));
        let request = export_request(db, ExportFormat::Csv, &refused, by_id.clone(), &[]);
        let error = QueryEngine::mongo_export(&manager, &queries, id, &request).await.unwrap_err();
        assert!(error.contains("Choose at least one field"), "{name}: {error}");
        assert!(!refused.exists(), "{name}");

        client.database(db).drop().await.unwrap();
        manager.disconnect(&id).await.unwrap();
    }
    let left: Vec<_> = std::fs::read_dir(dir.path()).unwrap().map(|entry| entry.unwrap().file_name()).collect();
    assert!(left.iter().all(|name| !name.to_string_lossy().ends_with(".tmp")), "temporary files left: {left:?}");
}
