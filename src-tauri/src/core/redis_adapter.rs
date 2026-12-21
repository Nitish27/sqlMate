//! Connections to one Redis or Valkey server.
use crate::core::key_value::{Keyspace, KeyspaceDb};
use crate::core::redis_changes::{Check, Expect, Planned};
use crate::core::redis_console::{self, CommandDoc, CommandFlags};
use crate::core::ConnectionConfig;
use anyhow::{anyhow, bail, Context, Result};
use redis::aio::MultiplexedConnection;
use redis::{
    AsyncConnectionConfig, Client, ClientTlsConfig, ConnectionAddr, ConnectionInfo, FromRedisValue,
    IntoConnectionInfo, RedisConnectionInfo, TlsCertificates,
};
use std::collections::HashMap;
use std::future::Future;
use std::time::Duration;
use tokio::sync::Mutex;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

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
    /// Writes go through a connection of their own: `WATCH` belongs to a connection, so nothing
    /// else may use it between the checks and `EXEC`. Held locked for the whole write.
    writer: Mutex<Option<MultiplexedConnection>>,
    /// Each console tab's own connection. They have no response timeout, so blocking commands can
    /// wait; Stop or closing the tab closes the connection.
    consoles: Mutex<HashMap<Uuid, Console>>,
    /// `COMMAND INFO` by lowercase name; `None` for a name the server does not know.
    command_info: Mutex<HashMap<String, Option<CommandFlags>>>,
    pub server_version: String,
    pub old_server: bool,
    pub database_count: u32,
}

struct Console {
    db: u32,
    connection: MultiplexedConnection,
    /// Cancelled when the tab's connection closes, so a command still waiting on it ends too.
    closed: CancellationToken,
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
    let password = password.filter(|password| !password.is_empty());
    if let Some(user) = config.username.as_deref().filter(|user| !user.trim().is_empty()) {
        // The client sends AUTH only with a password. Without one, a username would be dropped
        // and the connection would stay signed in as `default`.
        settings = settings.set_username(user).set_password(password.unwrap_or_default());
    } else if let Some(password) = password {
        settings = settings.set_password(password);
    }
    let mut session = Session {
        info: addr.into_connection_info()?.set_redis_settings(settings),
        tls: if config.ssl_enabled { Some(tls_certificates(config)?) } else { None },
        connections: Mutex::new(HashMap::new()),
        writer: Mutex::new(None),
        consoles: Mutex::new(HashMap::new()),
        command_info: Mutex::new(HashMap::new()),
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
        self.open_with(db, Some(RESPONSE_TIMEOUT)).await
    }

    async fn open_with(&self, db: u32, response_timeout: Option<Duration>) -> Result<MultiplexedConnection> {
        let settings = self.info.redis_settings().clone().set_db(db.into());
        let info = self.info.clone().set_redis_settings(settings);
        let client = match &self.tls {
            Some(tls) => Client::build_with_tls(info, tls.clone())?,
            None => Client::open(info)?,
        };
        let options = AsyncConnectionConfig::new()
            .set_connection_timeout(Some(CONNECTION_TIMEOUT))
            .set_response_timeout(response_timeout);
        Ok(client.get_multiplexed_async_connection_with_config(&options).await?)
    }

    fn check_database(&self, db: u32) -> Result<()> {
        if db >= self.database_count {
            bail!("Redis database {db} does not exist. This server has databases 0 to {}.", self.database_count - 1);
        }
        Ok(())
    }

    /// `UNLINK` frees memory in the background; servers before 4.0 only have `DEL`.
    pub fn has_unlink(&self) -> bool {
        self.server_version.split('.').next().and_then(|major| major.parse::<u32>().ok()).is_none_or(|major| major >= 4)
    }

    /// The cached connection for this database index, opened when first needed.
    pub async fn connection(&self, db: u32) -> Result<MultiplexedConnection> {
        self.check_database(db)?;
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

    /// The server's flags for one command, asked once per name. `None` when the server does not
    /// know the name or will not say (no permission for `COMMAND`): the console then counts the
    /// command as a write. Failures are not remembered, so the next line asks again.
    pub async fn command_flags(&self, name: &str) -> Option<CommandFlags> {
        let name = name.to_lowercase();
        if let Some(known) = self.command_info.lock().await.get(&name) {
            return known.clone();
        }
        let reply: redis::Value = self.query(0, redis::cmd("COMMAND").arg("INFO").arg(&name)).await.ok()?;
        let flags = redis_console::parse_command_info(&reply).remove(&name);
        self.command_info.lock().await.insert(name, flags.clone());
        flags
    }

    /// Command names with their summaries from `COMMAND DOCS` (Redis 7.0+), or only the names
    /// from `COMMAND` before that.
    pub async fn command_docs(&self) -> Result<Vec<CommandDoc>> {
        if let Ok(reply) = self.query::<redis::Value>(0, redis::cmd("COMMAND").arg("DOCS")).await {
            let docs = redis_console::parse_command_docs(&reply);
            if !docs.is_empty() {
                return Ok(docs);
            }
        }
        let reply: redis::Value = self.query(0, &redis::cmd("COMMAND")).await?;
        let mut names: Vec<String> = redis_console::parse_command_info(&reply).into_keys().collect();
        names.sort();
        Ok(names.into_iter().map(|name| CommandDoc { name, summary: String::new() }).collect())
    }

    /// The console tab's connection to `db`, opened when first needed. Another database for the
    /// same tab replaces it, so a tab never has more than one.
    async fn console(&self, tab: Uuid, db: u32) -> Result<(MultiplexedConnection, CancellationToken)> {
        self.check_database(db)?;
        if let Some(console) = self.consoles.lock().await.get(&tab).filter(|console| console.db == db) {
            return Ok((console.connection.clone(), console.closed.clone()));
        }
        let connection = self.open_with(db, None).await?;
        let console = Console { db, connection: connection.clone(), closed: CancellationToken::new() };
        let closed = console.closed.clone();
        if let Some(replaced) = self.consoles.lock().await.insert(tab, console) {
            replaced.closed.cancel();
        }
        Ok((connection, closed))
    }

    /// Runs one console command on the tab's own connection, never on the browser's or the writer's.
    /// An error reply from the server comes back as a [`redis::RedisError`] inside the error.
    pub async fn console_command(&self, tab: Uuid, db: u32, args: &[Vec<u8>]) -> Result<redis::Value> {
        let (mut connection, closed) = self.console(tab, db).await?;
        let mut command = redis::Cmd::new();
        for arg in args {
            command.arg(arg.as_slice());
        }
        // The command holds a handle of its own, so closing the tab must end it as well.
        let reply = tokio::select! {
            reply = command.query_async(&mut connection) => reply,
            _ = closed.cancelled() => bail!("Cancelled"),
        };
        match reply {
            Ok(reply) => Ok(reply),
            Err(error) => {
                if error.is_io_error() || error.is_unrecoverable_error() {
                    self.close_console(&tab).await;
                }
                Err(error.into())
            }
        }
    }

    /// Dropping the last handle closes the connection, which also ends a blocked command.
    pub async fn close_console(&self, tab: &Uuid) {
        if let Some(console) = self.consoles.lock().await.remove(tab) {
            console.closed.cancel();
        }
    }

    pub async fn close_consoles(&self) {
        for (_, console) in self.consoles.lock().await.drain() {
            console.closed.cancel();
        }
    }

    /// Runs a plan on the writer: `WATCH` and the checks, then the writes in `MULTI`/`EXEC`.
    /// `between` runs after the checks pass and before `EXEC`; tests use it to write meanwhile.
    pub async fn apply(&self, db: u32, planned: &Planned, between: impl Future<Output = ()>) -> Result<Vec<redis::Value>> {
        self.check_database(db)?;
        let mut writer = self.writer.lock().await;
        let connection = match writer.as_mut() {
            Some(connection) => connection,
            None => writer.insert(self.open(0).await?),
        };
        let result = apply_on(connection, db, planned, between).await;
        if result.as_ref().is_err_and(broken) {
            *writer = None;
        }
        result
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

async fn apply_on(
    connection: &mut MultiplexedConnection,
    db: u32,
    planned: &Planned,
    between: impl Future<Output = ()>,
) -> Result<Vec<redis::Value>> {
    redis::cmd("SELECT").arg(db).query_async::<()>(connection).await?;
    if !planned.watch.is_empty() || !planned.checks.is_empty() {
        let mut pipe = redis::pipe();
        // A check on a key that changed type answers WRONGTYPE: that is a failed check, not a failure.
        pipe.ignore_errors();
        if !planned.watch.is_empty() {
            pipe.cmd("WATCH");
            for key in &planned.watch {
                pipe.arg(key);
            }
            pipe.ignore();
        }
        for check in &planned.checks {
            pipe.add_command(command(&check.command));
        }
        let replies: Vec<redis::RedisResult<redis::Value>> = match pipe.query_async(connection).await {
            Ok(replies) => replies,
            Err(error) => {
                unwatch(connection).await;
                return Err(error.into());
            }
        };
        if let Some((check, _)) = planned.checks.iter().zip(&replies).find(|(check, reply)| !satisfied(check, reply)) {
            unwatch(connection).await;
            bail!(check.conflict.clone());
        }
    }
    between.await;

    let mut pipe = redis::pipe();
    pipe.atomic();
    for write in &planned.writes {
        pipe.add_command(command(write));
    }
    // `EXEC` answers nil when a watched key changed after `WATCH`; nothing was written then.
    let replies: Option<Vec<redis::Value>> = pipe
        .query_async(connection)
        .await
        .map_err(exec_failed)?;
    replies.ok_or_else(|| anyhow!(planned.conflict.clone()))
}

async fn unwatch(connection: &mut MultiplexedConnection) {
    let _ = redis::cmd("UNWATCH").query_async::<()>(connection).await;
}

fn command(parts: &[Vec<u8>]) -> redis::Cmd {
    let mut command = redis::Cmd::new();
    for part in parts {
        command.arg(part.as_slice());
    }
    command
}

fn satisfied(check: &Check, reply: &redis::RedisResult<redis::Value>) -> bool {
    use redis::Value;
    let Ok(reply) = reply else { return false };
    let empty = matches!(reply, Value::Nil | Value::Int(0));
    match &check.expect {
        Expect::Absent => empty,
        Expect::Present => !empty,
        Expect::Equals(expected) => {
            let actual = match reply {
                Value::Nil => None,
                Value::BulkString(bytes) => Some(bytes.clone()),
                Value::SimpleString(text) => Some(text.as_bytes().to_vec()),
                Value::Okay => Some(b"OK".to_vec()),
                Value::Int(number) => Some(number.to_string().into_bytes()),
                _ => return false,
            };
            actual == *expected
        }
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

/// `EXEC` failed part-way. The Redis error stays attached, so [`broken`] can still see it.
fn exec_failed(error: redis::RedisError) -> anyhow::Error {
    let message = format!("Redis refused part of the change, so some of it may be saved. Reload to see the current value. {error}");
    anyhow::Error::new(error).context(message)
}

/// Whether the error means the connection broke, so it must not be used again.
fn broken(error: &anyhow::Error) -> bool {
    error.downcast_ref::<redis::RedisError>().is_some_and(|error| error.is_io_error() || error.is_unrecoverable_error())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_connection_that_broke_during_exec_is_recognised() {
        let reset = redis::RedisError::from(std::io::Error::new(std::io::ErrorKind::ConnectionReset, "connection reset"));
        let error = exec_failed(reset);
        assert!(broken(&error));
        assert!(error.to_string().starts_with("Redis refused part of the change"), "{error}");
        assert!(error.to_string().contains("connection reset"), "{error}");
        let refused = exec_failed(redis::RedisError::from((redis::ErrorKind::Client, "bad reply")));
        assert!(!broken(&refused));
        assert!(!broken(&anyhow!("plain")));
    }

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
