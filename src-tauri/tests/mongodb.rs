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
use std::time::Duration;

const PASSWORD: &str = "sqlmate-smoke-only";
const SERVERS: [(&str, u16); 4] =
    [("MongoDB 4.4", 27044), ("MongoDB 7.0", 27070), ("MongoDB 8.0", 27080), ("MongoDB 9.0", 27090)];
const TLS_PORT: u16 = 27091;
const CA: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../smoke/mongo-tls/ca.crt");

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
