//! Connections to one Redis or Valkey server.
use crate::core::key_value::{Keyspace, KeyspaceDb};
use crate::core::ConnectionConfig;
use anyhow::{bail, Context, Result};
use redis::aio::MultiplexedConnection;
use redis::{
    AsyncConnectionConfig, Client, ClientTlsConfig, ConnectionAddr, ConnectionInfo, FromRedisValue,
    IntoConnectionInfo, RedisConnectionInfo, TlsCertificates,
};
use std::collections::HashMap;
use std::time::Duration;
use tokio::sync::Mutex;

const CONNECTION_TIMEOUT: Duration = Duration::from_secs(10);
const RESPONSE_TIMEOUT: Duration = Duration::from_secs(30);
/// What Redis ships with, for servers that do not let this user read their configuration.
const DEFAULT_DATABASE_COUNT: u32 = 16;

/// One server, with a connection of its own for each database index: a connection never
/// switches database, so concurrent requests cannot land in the wrong one.
pub struct Session {
    info: ConnectionInfo,
    tls: Option<TlsCertificates>,
    connections: Mutex<HashMap<u32, MultiplexedConnection>>,
    pub server_version: String,
    pub old_server: bool,
    pub database_count: u32,
}

/// `config.host` is where to connect (`127.0.0.1` behind an SSH tunnel) and `port` its port.
pub async fn connect(config: &ConnectionConfig, password: Option<&str>, port: u16) -> Result<Session> {
    crate::install_crypto_provider();
    let host = config.host.as_deref().map(str::trim).unwrap_or_default().to_string();
    let addr = if config.ssl_enabled {
        ConnectionAddr::TcpTls { host, port, insecure: false, tls_params: None }
    } else {
        ConnectionAddr::Tcp(host, port)
    };
    // Credentials go into the connection info, never into a URL: any character works, and
    // errors cannot repeat them.
    let mut settings = RedisConnectionInfo::default();
    if let Some(user) = config.username.as_deref().filter(|user| !user.trim().is_empty()) {
        settings = settings.set_username(user);
    }
    if let Some(password) = password.filter(|password| !password.is_empty()) {
        settings = settings.set_password(password);
    }
    let mut session = Session {
        info: addr.into_connection_info()?.set_redis_settings(settings),
        tls: if config.ssl_enabled { Some(tls_certificates(config)?) } else { None },
        connections: Mutex::new(HashMap::new()),
        server_version: String::new(),
        old_server: false,
        database_count: DEFAULT_DATABASE_COUNT,
    };

    let mut connection = session.open(0).await?;
    redis::cmd("PING").query_async::<()>(&mut connection).await?;
    let server: String = redis::cmd("INFO").arg("server").query_async(&mut connection).await?;
    (session.server_version, session.old_server) = server_version(&server);
    let cluster: String = redis::cmd("INFO").arg("cluster").query_async(&mut connection).await?;
    if cluster_enabled(&cluster) {
        bail!("Redis Cluster is not supported yet. Connect to a single node.");
    }
    let databases: redis::RedisResult<Vec<String>> =
        redis::cmd("CONFIG").arg("GET").arg("databases").query_async(&mut connection).await;
    if let Some(count) = databases.ok().and_then(|reply| reply.get(1)?.parse::<u32>().ok()).filter(|count| *count > 0) {
        session.database_count = count;
    }
    session.connections.get_mut().insert(0, connection);
    Ok(session)
}

fn tls_certificates(config: &ConnectionConfig) -> Result<TlsCertificates> {
    let path = |path: &Option<String>| path.clone().filter(|path| !path.trim().is_empty());
    let read = |path: String, what: &str| std::fs::read(&path).with_context(|| format!("Cannot read the {what} {path}"));
    let client_tls = match (path(&config.ssl_cert_path), path(&config.ssl_key_path)) {
        (Some(cert), Some(key)) => Some(ClientTlsConfig {
            client_cert: read(cert, "client certificate")?,
            client_key: read(key, "client key")?,
        }),
        _ => None,
    };
    // Without a CA file, the system's trusted roots are used.
    let root_cert = path(&config.ssl_ca_path).map(|ca| read(ca, "CA certificate")).transpose()?;
    Ok(TlsCertificates { client_tls, root_cert })
}

impl Session {
    async fn open(&self, db: u32) -> Result<MultiplexedConnection> {
        let settings = self.info.redis_settings().clone().set_db(db.into());
        let info = self.info.clone().set_redis_settings(settings);
        let client = match &self.tls {
            Some(tls) => Client::build_with_tls(info, tls.clone())?,
            None => Client::open(info)?,
        };
        let options = AsyncConnectionConfig::new()
            .set_connection_timeout(Some(CONNECTION_TIMEOUT))
            .set_response_timeout(Some(RESPONSE_TIMEOUT));
        Ok(client.get_multiplexed_async_connection_with_config(&options).await?)
    }

    /// The cached connection for this database index, opened when first needed.
    pub async fn connection(&self, db: u32) -> Result<MultiplexedConnection> {
        if db >= self.database_count {
            bail!("Redis database {db} does not exist. This server has databases 0 to {}.", self.database_count - 1);
        }
        if let Some(connection) = self.connections.lock().await.get(&db) {
            return Ok(connection.clone());
        }
        // Opened without holding the lock, so a slow database does not hold up the others.
        let connection = self.open(db).await?;
        Ok(self.connections.lock().await.entry(db).or_insert(connection).clone())
    }

    /// Runs one command, and drops a connection that broke so that the next call reconnects.
    pub async fn query<T: FromRedisValue>(&self, db: u32, command: &redis::Cmd) -> Result<T> {
        let mut connection = self.connection(db).await?;
        let reply = command.query_async(&mut connection).await;
        self.checked(db, reply).await
    }

    /// Runs several commands in one round trip, like `query`.
    pub async fn query_pipe<T: FromRedisValue>(&self, db: u32, pipe: &redis::Pipeline) -> Result<T> {
        let mut connection = self.connection(db).await?;
        let reply = pipe.query_async(&mut connection).await;
        self.checked(db, reply).await
    }

    async fn checked<T>(&self, db: u32, reply: redis::RedisResult<T>) -> Result<T> {
        match reply {
            Ok(reply) => Ok(reply),
            Err(error) => {
                if error.is_io_error() || error.is_unrecoverable_error() {
                    // The next call opens a new connection.
                    self.connections.lock().await.remove(&db);
                }
                Err(error.into())
            }
        }
    }

    pub async fn keyspace(&self) -> Result<Keyspace> {
        let info: String = self.query(0, redis::cmd("INFO").arg("keyspace")).await?;
        Ok(Keyspace {
            databases: parse_keyspace(&info, self.database_count),
            server_version: self.server_version.clone(),
            old_server: self.old_server,
        })
    }
}

/// A `name:value` line of an `INFO` reply.
fn info_field<'a>(info: &'a str, name: &str) -> Option<&'a str> {
    info.lines().find_map(|line| line.trim_end().strip_prefix(name)?.strip_prefix(':'))
}

/// Lines such as `db3:keys=12,expires=1,avg_ttl=0`. Databases without keys have no line.
fn parse_keyspace(info: &str, database_count: u32) -> Vec<KeyspaceDb> {
    let mut found = HashMap::new();
    for line in info.lines() {
        let Some((name, fields)) = line.trim_end().split_once(':') else { continue };
        let Some(index) = name.strip_prefix("db").and_then(|index| index.parse::<u32>().ok()) else { continue };
        let field = |key: &str| {
            fields.split(',').find_map(|pair| pair.strip_prefix(key)?.strip_prefix('=')?.parse().ok()).unwrap_or(0)
        };
        found.insert(index, (field("keys"), field("expires")));
    }
    (0..database_count)
        .map(|index| {
            let (keys, expires) = found.get(&index).copied().unwrap_or_default();
            KeyspaceDb { index, keys, expires }
        })
        .collect()
}

fn cluster_enabled(info: &str) -> bool {
    info_field(info, "cluster_enabled") == Some("1")
}

/// The version and whether it is older than 6.0. Valkey reports a compatible Redis version too.
fn server_version(info: &str) -> (String, bool) {
    let version = info_field(info, "redis_version").unwrap_or_default().to_string();
    let major = version.split('.').next().and_then(|major| major.parse::<u32>().ok());
    let old = major.is_some_and(|major| major < 6);
    (version, old)
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEYSPACE: &str = "# Keyspace\r\ndb0:keys=12408,expires=3,avg_ttl=0\r\ndb3:keys=12,expires=1,avg_ttl=5,subexpiry=0\r\n";

    #[test]
    fn every_database_is_listed_with_its_counts() {
        let databases = parse_keyspace(KEYSPACE, 4);
        assert_eq!(
            databases,
            [
                KeyspaceDb { index: 0, keys: 12408, expires: 3 },
                KeyspaceDb { index: 1, keys: 0, expires: 0 },
                KeyspaceDb { index: 2, keys: 0, expires: 0 },
                KeyspaceDb { index: 3, keys: 12, expires: 1 },
            ]
        );
        assert_eq!(parse_keyspace("# Keyspace\r\n", 2).len(), 2);
    }

    #[test]
    fn a_cluster_node_is_recognised() {
        assert!(cluster_enabled("# Cluster\r\ncluster_enabled:1\r\n"));
        assert!(!cluster_enabled("# Cluster\r\ncluster_enabled:0\r\n"));
        assert!(!cluster_enabled(""));
    }

    #[test]
    fn servers_older_than_6_are_flagged() {
        let info = |version: &str| format!("# Server\r\nredis_version:{version}\r\nredis_mode:standalone\r\n");
        assert_eq!(server_version(&info("5.0.14")), ("5.0.14".to_string(), true));
        assert_eq!(server_version(&info("6.2.14")), ("6.2.14".to_string(), false));
        // Valkey reports a compatible Redis version as well as its own.
        assert_eq!(server_version(&format!("{}valkey_version:8.0.1\r\n", info("7.2.4"))), ("7.2.4".to_string(), false));
    }
}
