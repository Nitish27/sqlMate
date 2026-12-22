//! MongoDB against real servers. Needs the smoke Compose stack and SQLMATE_SMOKE=1.
//!
//! Servers, each the only member of replica set `rs0`, user `sqlmate` / `sqlmate-smoke-only`
//! (root): MongoDB 4.4 on 27044, 7.0 on 27070, 8.0 on 27080, 9.0 on 27090, and 9.0 with TLS only
//! on 27091 (CA and client certificate in `smoke/mongo-tls`, X.509 user
//! `CN=sqlmate-x509,OU=smoke,O=SQLMate Client`). Tests run at the same time, so each one that
//! writes uses a database of its own, named `sqlmate_<test>`.
use mongodb::bson::doc;
use mongodb::options::{ClientOptions, Tls, TlsOptions};
use mongodb::Client;
use rustls::crypto::CryptoProvider;
use serde_json::{json, Value};
use sqlmate_db_lib::core::connection_manager::ConnectionManager;
use sqlmate_db_lib::core::document::Topology;
use sqlmate_db_lib::core::mongo_adapter;
use sqlmate_db_lib::core::ConnectionConfig;
use std::time::Duration;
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
