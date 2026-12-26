use crate::core::socks_bridge::{self, SocksBridge};
use crate::core::ssh_tunnel::{self, SshSession, SshTunnel};
use crate::core::tab_session::{TabSession, TransactionState};
use crate::core::duckdb_database::DuckDbDatabase;
use crate::core::{
    clickhouse_adapter, execution_policy::SafetyMode, mongo_adapter, redis_adapter, sql_server_adapter, ConnectionConfig,
    DatabaseType, MongoRoute,
};
use anyhow::{anyhow, Result};
use sqlx::mysql::{MySqlConnectOptions, MySqlSslMode};
use sqlx::postgres::{PgConnectOptions, PgSslMode};
use sqlx::sqlite::SqliteConnectOptions;
use sqlx::{MySql, MySqlPool, PgPool, Pool, Postgres, Sqlite, SqlitePool};
use std::collections::HashMap;
use std::future::Future;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{Mutex, OwnedRwLockReadGuard, OwnedRwLockWriteGuard, RwLock};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

fn mysql_ssl_mode(config: &ConnectionConfig) -> Result<MySqlSslMode> {
    if !config.ssl_enabled {
        return Ok(MySqlSslMode::Disabled);
    }
    match config.ssl_mode.as_deref().unwrap_or("prefer") {
        "disable" => Ok(MySqlSslMode::Disabled),
        "prefer" => Ok(MySqlSslMode::Preferred),
        "require" => Ok(MySqlSslMode::Required),
        "verify-ca" => Ok(MySqlSslMode::VerifyCa),
        "verify-full" => Ok(MySqlSslMode::VerifyIdentity),
        mode => Err(anyhow!("Unsupported MySQL SSL mode: {}", mode)),
    }
}

fn postgres_ssl_mode(config: &ConnectionConfig) -> Result<PgSslMode> {
    if !config.ssl_enabled {
        return Ok(PgSslMode::Disable);
    }
    match config.ssl_mode.as_deref().unwrap_or("prefer") {
        "disable" => Ok(PgSslMode::Disable),
        "prefer" => Ok(PgSslMode::Prefer),
        "require" => Ok(PgSslMode::Require),
        "verify-ca" => Ok(PgSslMode::VerifyCa),
        "verify-full" => Ok(PgSslMode::VerifyFull),
        mode => Err(anyhow!("Unsupported PostgreSQL SSL mode: {}", mode)),
    }
}

/// The key the SSH server shows, checked against the saved key or else `~/.ssh/known_hosts`.
pub async fn inspect_ssh_host_key(
    host: &str,
    port: u16,
    saved: Option<&str>,
) -> Result<ssh_tunnel::HostKeyCheck> {
    ssh_tunnel::inspect_host_key(host, port, saved, &ssh_tunnel::default_known_hosts()).await
}

/// The SSH server's key with this fingerprint, of any key type.
pub async fn find_ssh_host_key(host: &str, port: u16, fingerprint: &str) -> Result<Option<String>> {
    ssh_tunnel::find_host_key(host, port, fingerprint).await
}

fn revoke_ai_on_production_transition(
    previous: Option<&ConnectionConfig>,
    next: &mut ConnectionConfig,
) {
    if next.environment.as_deref() == Some("production")
        && previous.is_some_and(|config| config.environment.as_deref() != Some("production"))
    {
        next.ai_enabled = Some(false);
    }
}

fn validate_connection_config(config: &ConnectionConfig) -> Result<()> {
    match config.db_type {
        DatabaseType::MongoDb => {
            mongo_adapter::validate(config)?;
            validate_ssh(config)?;
        }
        DatabaseType::Redis => {
            // A user is optional: without one, Redis signs in as `default`.
            if config.host.as_deref().unwrap_or_default().trim().is_empty() {
                return Err(anyhow!("Database host is required"));
            }
            if config.port == Some(0) {
                return Err(anyhow!("Database port must be between 1 and 65535"));
            }
            let index = config.database.as_deref().map(str::trim).filter(|index| !index.is_empty());
            if index.is_some_and(|index| index.parse::<u32>().is_err()) {
                return Err(anyhow!("Database index must be a number, such as 0"));
            }
            // The rule is `mongo_adapter::TLS_OVER_FORWARD`'s: TLS over SSH only where the certificate
            // is checked against the real host name. A forwarded port ends at localhost.
            if config.ssl_enabled && config.ssh_enabled {
                return Err(anyhow!("TLS over SSH is not supported for Redis yet: the tunnel ends at localhost, so the server certificate cannot be checked. Use one or the other."));
            }
            if config.ssl_enabled {
                validate_client_certificate(config)?;
            }
            validate_ssh(config)?;
        }
        DatabaseType::Sqlite | DatabaseType::DuckDb => {
            if config
                .database
                .as_deref()
                .unwrap_or_default()
                .trim()
                .is_empty()
            {
                return Err(anyhow!("Database file path is required"));
            }
        }
        DatabaseType::Postgres | DatabaseType::MySql | DatabaseType::SqlServer | DatabaseType::ClickHouse => {
            if config.host.as_deref().unwrap_or_default().trim().is_empty() {
                return Err(anyhow!("Database host is required"));
            }
            if config.port == Some(0) {
                return Err(anyhow!("Database port must be between 1 and 65535"));
            }
            if config
                .username
                .as_deref()
                .unwrap_or_default()
                .trim()
                .is_empty()
            {
                return Err(anyhow!("Database user is required"));
            }
            if matches!(config.db_type, DatabaseType::Postgres | DatabaseType::SqlServer | DatabaseType::ClickHouse)
                && config
                    .database
                    .as_deref()
                    .unwrap_or_default()
                    .trim()
                    .is_empty()
            {
                return Err(anyhow!("Database name is required"));
            }
            if matches!(config.db_type, DatabaseType::SqlServer) {
                if config.ssh_enabled || config.ssl_cert_path.is_some() || config.ssl_key_path.is_some() {
                    return Err(anyhow!("SQL Server preview supports direct SQL authentication without SSH or client certificates"));
                }
                if !config.ssl_enabled || config.ssl_mode.as_deref() != Some("verify-full") {
                    return Err(anyhow!("SQL Server requires TLS with server identity verification"));
                }
            }
            if matches!(config.db_type, DatabaseType::ClickHouse) {
                if config.ssh_enabled || config.ssl_cert_path.is_some() || config.ssl_key_path.is_some() {
                    return Err(anyhow!("ClickHouse preview supports direct HTTPS without SSH or client certificates"));
                }
                if !config.ssl_enabled || config.ssl_mode.as_deref() != Some("verify-full") {
                    return Err(anyhow!("ClickHouse requires HTTPS with server identity verification"));
                }
            }
            if config.ssl_enabled {
                match config.db_type {
                    DatabaseType::Postgres => {
                        postgres_ssl_mode(config)?;
                    }
                    DatabaseType::MySql => {
                        mysql_ssl_mode(config)?;
                    }
                    DatabaseType::SqlServer | DatabaseType::ClickHouse => {},
                    DatabaseType::Sqlite | DatabaseType::DuckDb | DatabaseType::Redis | DatabaseType::MongoDb => unreachable!(),
                }
                if config.ssh_enabled && config.ssl_mode.as_deref() == Some("verify-full") {
                    return Err(anyhow!("Verify-full over SSH is not supported because the tunnel uses localhost; use verify-ca or connect directly"));
                }
                validate_client_certificate(config)?;
            }
            validate_ssh(config)?;
        }
    }
    Ok(())
}

fn validate_client_certificate(config: &ConnectionConfig) -> Result<()> {
    let has_cert = config
        .ssl_cert_path
        .as_ref()
        .is_some_and(|path| !path.is_empty());
    let has_key = config
        .ssl_key_path
        .as_ref()
        .is_some_and(|path| !path.is_empty());
    if has_cert != has_key {
        return Err(anyhow!(
            "SSL client certificate and key must be set together"
        ));
    }
    Ok(())
}

fn validate_ssh(config: &ConnectionConfig) -> Result<()> {
    if !config.ssh_enabled {
        return Ok(());
    }
    if config
        .ssh_host
        .as_deref()
        .unwrap_or_default()
        .trim()
        .is_empty()
    {
        return Err(anyhow!("SSH host is required"));
    }
    if config.ssh_port == Some(0) {
        return Err(anyhow!("SSH port must be between 1 and 65535"));
    }
    if config
        .ssh_username
        .as_deref()
        .unwrap_or_default()
        .trim()
        .is_empty()
    {
        return Err(anyhow!("SSH user is required"));
    }
    if config.ssh_auth_method.as_deref() == Some("key")
        && config
            .ssh_private_key_path
            .as_deref()
            .unwrap_or_default()
            .is_empty()
    {
        return Err(anyhow!("SSH private key path is required"));
    }
    Ok(())
}

/// Closing a pool waits for its connections to come back, which a dead network never allows.
const CLOSE_TIMEOUT: Duration = Duration::from_secs(5);

async fn close_pool<DB: sqlx::Database>(pool: Option<Pool<DB>>) {
    if let Some(pool) = pool {
        let _ = tokio::time::timeout(CLOSE_TIMEOUT, pool.close()).await;
    }
}

/// What keeps a connection's way through SSH open. Dropping it closes the way and its connections;
/// nothing reads it.
#[allow(dead_code)]
enum SshRoute {
    Tunnel(SshTunnel),
    Bridge(SocksBridge),
}

pub struct ConnectionManager {
    postgres_pools: Arc<Mutex<HashMap<Uuid, PgPool>>>,
    mysql_pools: Arc<Mutex<HashMap<Uuid, MySqlPool>>>,
    sqlite_pools: Arc<Mutex<HashMap<Uuid, SqlitePool>>>,
    duckdb_databases: Mutex<HashMap<Uuid, Arc<DuckDbDatabase>>>,
    clickhouse_sessions: Mutex<HashMap<Uuid, clickhouse_adapter::Session>>,
    redis_sessions: Mutex<HashMap<Uuid, Arc<redis_adapter::Session>>>,
    mongo_sessions: Mutex<HashMap<Uuid, Arc<mongo_adapter::Session>>>,
    configs: Arc<Mutex<HashMap<Uuid, ConnectionConfig>>>,
    passwords: Arc<Mutex<HashMap<Uuid, Option<String>>>>,
    tunnels: Mutex<HashMap<Uuid, SshRoute>>,
    context_locks: Mutex<HashMap<Uuid, Arc<RwLock<()>>>>,
    /// Each query tab's own database connection, by connection and tab.
    tab_sessions: Mutex<HashMap<(Uuid, Uuid), Arc<TabSession>>>,
    /// Cancelled when the connection is closed, which stops its queries.
    closing: Mutex<HashMap<Uuid, CancellationToken>>,
}

impl ConnectionManager {
    pub fn new() -> Self {
        Self {
            postgres_pools: Arc::new(Mutex::new(HashMap::new())),
            mysql_pools: Arc::new(Mutex::new(HashMap::new())),
            sqlite_pools: Arc::new(Mutex::new(HashMap::new())),
            duckdb_databases: Mutex::new(HashMap::new()),
            clickhouse_sessions: Mutex::new(HashMap::new()),
            redis_sessions: Mutex::new(HashMap::new()),
            mongo_sessions: Mutex::new(HashMap::new()),
            configs: Arc::new(Mutex::new(HashMap::new())),
            passwords: Arc::new(Mutex::new(HashMap::new())),
            tunnels: Mutex::new(HashMap::new()),
            context_locks: Mutex::new(HashMap::new()),
            tab_sessions: Mutex::new(HashMap::new()),
            closing: Mutex::new(HashMap::new()),
        }
    }

    /// Cancelled by the Stop button through its own handle, or by closing the connection.
    pub async fn query_token(&self, id: &Uuid) -> CancellationToken {
        self.closing.lock().await.entry(*id).or_default().child_token()
    }

    /// Runs a read that closing the connection may abandon. Never use it for changes: those must
    /// finish, or the user would not know whether they were saved.
    pub async fn until_closed<T>(&self, id: &Uuid, read: impl Future<Output = Result<T>>) -> Result<T> {
        let closed = self.query_token(id).await;
        tokio::select! {
            result = read => result,
            _ = closed.cancelled() => Err(anyhow!("The connection was closed")),
        }
    }

    async fn cancel_queries(&self, id: &Uuid) {
        if let Some(token) = self.closing.lock().await.remove(id) {
            token.cancel();
        }
    }

    pub async fn tab_session(&self, id: &Uuid, tab: &Uuid) -> Arc<TabSession> {
        self.tab_sessions.lock().await.entry((*id, *tab)).or_default().clone()
    }

    /// Tabs whose transaction still has to be committed or rolled back.
    pub async fn open_transactions(&self, id: &Uuid) -> Vec<Uuid> {
        let sessions = self.tab_sessions.lock().await;
        sessions
            .iter()
            .filter(|((connection, _), session)| {
                connection == id && session.state() != TransactionState::Idle
            })
            .map(|((_, tab), _)| *tab)
            .collect()
    }

    pub async fn close_tab_session(&self, id: &Uuid, tab: &Uuid) {
        let session = self.tab_sessions.lock().await.remove(&(*id, *tab));
        if let Some(session) = session {
            session.close().await;
        }
        let redis = self.redis_sessions.lock().await.get(id).cloned();
        if let Some(redis) = redis {
            redis.close_console(tab).await;
        }
        let mongo = self.mongo_sessions.lock().await.get(id).cloned();
        if let Some(mongo) = mongo {
            mongo.close_console(tab).await;
        }
    }

    async fn close_tab_sessions(&self, id: &Uuid) {
        let sessions: Vec<_> = {
            let mut all = self.tab_sessions.lock().await;
            let tabs: Vec<_> = all.keys().filter(|key| key.0 == *id).copied().collect();
            tabs.iter().filter_map(|key| all.remove(key)).collect()
        };
        futures::future::join_all(sessions.iter().map(|session| session.close())).await;
    }

    /// Closes the Redis console connections, ending any command still waiting on them. Not on a
    /// database switch: each console keeps the database it was opened on.
    async fn close_redis_consoles(&self, id: &Uuid) {
        let redis = self.redis_sessions.lock().await.get(id).cloned();
        if let Some(redis) = redis {
            redis.close_consoles().await;
        }
    }

    async fn require_no_open_transaction(&self, id: &Uuid) -> Result<()> {
        match self.open_transactions(id).await.len() {
            0 => Ok(()),
            1 => Err(anyhow!("A query tab has an open transaction. Commit it or roll it back first.")),
            open => Err(anyhow!("{open} query tabs have an open transaction. Commit them or roll them back first.")),
        }
    }

    async fn context_lock(&self, id: &Uuid) -> Arc<RwLock<()>> {
        self.context_locks
            .lock()
            .await
            .entry(*id)
            .or_insert_with(|| Arc::new(RwLock::new(())))
            .clone()
    }

    pub async fn execution_guard(&self, id: &Uuid) -> OwnedRwLockReadGuard<()> {
        self.context_lock(id).await.read_owned().await
    }

    /// Waits briefly for running queries, instead of freezing the window behind a long one.
    async fn change_guard(&self, id: &Uuid) -> Result<OwnedRwLockWriteGuard<()>> {
        tokio::time::timeout(Duration::from_secs(3), self.context_lock(id).await.write_owned())
            .await
            .map_err(|_| anyhow!("A query is still running on this connection. Stop it or wait for it, then try again."))
    }

    pub async fn connect(
        &self,
        mut config: ConnectionConfig,
        password: Option<String>,
    ) -> Result<()> {
        validate_connection_config(&config)?;
        if config.db_type.is_read_only_preview() {
            config.safety_mode = SafetyMode::Safe;
            config.ai_enabled = Some(false);
        }
        let id = config.id;
        let _guard = self.change_guard(&id).await?;
        self.close_tab_sessions(&id).await;
        self.close_redis_consoles(&id).await;
        let result = match config.db_type {
            DatabaseType::Postgres => {
                self.connect_postgres(config.clone(), password.clone())
                    .await
            }
            DatabaseType::MySql => self.connect_mysql(config.clone(), password.clone()).await,
            DatabaseType::Sqlite => self.connect_sqlite(config.clone()).await,
            DatabaseType::DuckDb => self.open_duckdb(&config).await,
            DatabaseType::SqlServer => {
                let mut client = sql_server_adapter::connect(&config, password.as_deref()).await?;
                sql_server_adapter::verify_read_account(&mut client).await
            }
            DatabaseType::ClickHouse => {
                let session = clickhouse_adapter::connect(&config, password.as_deref()).await?;
                self.clickhouse_sessions.lock().await.insert(id, session);
                Ok(())
            }
            DatabaseType::Redis => self.connect_redis(&config, password.as_deref()).await,
            DatabaseType::MongoDb => self.connect_mongo(&config, password.as_deref()).await,
        };
        result?;
        if !matches!(config.db_type, DatabaseType::ClickHouse) {
            self.clickhouse_sessions.lock().await.remove(&id);
        }
        if !matches!(config.db_type, DatabaseType::Redis) {
            self.redis_sessions.lock().await.remove(&id);
        }
        if !matches!(config.db_type, DatabaseType::MongoDb) {
            self.mongo_sessions.lock().await.remove(&id);
        }
        if !matches!(config.db_type, DatabaseType::DuckDb) {
            self.close_duckdb(&id).await;
        }
        match config.db_type {
            DatabaseType::Postgres => {
                let stale_mysql = self.mysql_pools.lock().await.remove(&id);
                let stale_sqlite = self.sqlite_pools.lock().await.remove(&id);
                close_pool(stale_mysql).await;
                close_pool(stale_sqlite).await;
            }
            DatabaseType::MySql => {
                let stale_postgres = self.postgres_pools.lock().await.remove(&id);
                let stale_sqlite = self.sqlite_pools.lock().await.remove(&id);
                close_pool(stale_postgres).await;
                close_pool(stale_sqlite).await;
            }
            DatabaseType::Redis | DatabaseType::MongoDb => {
                // The tunnel, if any, was replaced while connecting.
                let stale_postgres = self.postgres_pools.lock().await.remove(&id);
                let stale_mysql = self.mysql_pools.lock().await.remove(&id);
                let stale_sqlite = self.sqlite_pools.lock().await.remove(&id);
                close_pool(stale_postgres).await;
                close_pool(stale_mysql).await;
                close_pool(stale_sqlite).await;
            }
            DatabaseType::Sqlite | DatabaseType::DuckDb | DatabaseType::SqlServer | DatabaseType::ClickHouse => {
                let stale_postgres = self.postgres_pools.lock().await.remove(&id);
                let stale_mysql = self.mysql_pools.lock().await.remove(&id);
                close_pool(stale_postgres).await;
                close_pool(stale_mysql).await;
                if !matches!(config.db_type, DatabaseType::Sqlite) {
                    let stale_sqlite = self.sqlite_pools.lock().await.remove(&id);
                    close_pool(stale_sqlite).await;
                }
                self.tunnels.lock().await.remove(&id);
            }
        }
        let mut configs = self.configs.lock().await;
        revoke_ai_on_production_transition(configs.get(&id), &mut config);
        configs.insert(id, config);
        self.passwords.lock().await.insert(id, password);
        Ok(())
    }

    pub async fn execution_context(&self, id: &Uuid) -> Result<(String, SafetyMode)> {
        let configs = self.configs.lock().await;
        let config = configs
            .get(id)
            .ok_or_else(|| anyhow!("Connection not found"))?;
        // Each Redis and MongoDB request names its own database, and approvals are bound to the request.
        let database = match config.db_type {
            DatabaseType::Redis | DatabaseType::MongoDb => String::new(),
            _ => config.database.clone().unwrap_or_else(|| match config.db_type {
                DatabaseType::Postgres => "postgres".to_string(),
                _ => String::new(),
            }),
        };
        Ok((database, config.safety_mode))
    }

    pub async fn set_safety_mode(&self, id: &Uuid, mode: SafetyMode) -> Result<()> {
        let _guard = self.change_guard(id).await?;
        let config = self.get_config(id).await.map_err(|_| anyhow!("Connection not found"))?;
        if config.db_type.is_read_only_preview() && mode != SafetyMode::Safe {
            return Err(anyhow!("This connection is read-only"));
        }
        let reopen = matches!(config.db_type, DatabaseType::DuckDb)
            && (mode == SafetyMode::Safe) != (config.safety_mode == SafetyMode::Safe);
        if mode == SafetyMode::Safe || reopen {
            // Safe mode must not inherit settings or temporary functions from a writable session.
            self.require_no_open_transaction(id).await?;
            self.close_tab_sessions(id).await;
            self.close_redis_consoles(id).await;
        }
        if reopen {
            // Whether DuckDB can write at all is decided when the file is opened.
            let next = ConnectionConfig { safety_mode: mode, ..config.clone() };
            if let Err(error) = self.open_duckdb(&next).await {
                self.open_duckdb(&config).await.ok();
                return Err(error);
            }
        }
        let mut configs = self.configs.lock().await;
        let config = configs
            .get_mut(id)
            .ok_or_else(|| anyhow!("Connection not found"))?;
        config.safety_mode = mode;
        Ok(())
    }

    pub async fn authorize_ai(&self, id: &Uuid) -> Result<()> {
        let configs = self.configs.lock().await;
        let config = configs
            .get(id)
            .ok_or_else(|| anyhow!("Connection not found"))?;
        if config.ai_allowed() {
            Ok(())
        } else {
            Err(anyhow!("AI is disabled for this connection. Enable it in connection settings before sending schema or SQL to a provider."))
        }
    }

    pub async fn set_ai_metadata(
        &self,
        id: &Uuid,
        environment: String,
        ai_enabled: Option<bool>,
    ) -> Result<bool> {
        let _guard = self.change_guard(id).await?;
        let mut configs = self.configs.lock().await;
        let config = configs
            .get_mut(id)
            .ok_or_else(|| anyhow!("Connection not found"))?;
        let entering_production =
            config.environment.as_deref() != Some("production") && environment == "production";
        config.environment = Some(environment);
        config.ai_enabled = if entering_production {
            Some(false)
        } else {
            ai_enabled
        };
        Ok(config.ai_allowed())
    }

    pub async fn test_connection(
        &self,
        config: ConnectionConfig,
        password: Option<String>,
    ) -> Result<()> {
        if matches!(config.db_type, DatabaseType::DuckDb)
            && config.database.as_deref().is_some_and(DuckDbDatabase::is_open)
        {
            return Ok(()); // This app already has the file open, perhaps in another safety mode.
        }
        let probe = ConnectionManager::new();
        let id = config.id;
        probe.connect(config, password).await?;
        probe.disconnect(&id).await
    }

    async fn connect_postgres(
        &self,
        config: ConnectionConfig,
        password: Option<String>,
    ) -> Result<()> {
        let mut final_config = config.clone();

        let tunnel = if config.ssh_enabled {
            let tunnel = ssh_tunnel::open(&config).await?;
            final_config.host = Some("127.0.0.1".to_string());
            final_config.port = Some(tunnel.local_port);
            Some(tunnel)
        } else {
            None
        };

        let host = final_config.host.as_deref().unwrap_or("localhost");
        let port = final_config.port.unwrap_or(5432);
        let user = final_config.username.as_deref().unwrap_or("postgres");
        let db = final_config.database.as_deref().unwrap_or("postgres");
        let pass = password.unwrap_or_default();

        let mut opts = PgConnectOptions::new()
            .host(host)
            .port(port)
            .username(user)
            .password(&pass)
            .database(db);

        // Apply SSL settings
        if final_config.ssl_enabled {
            opts = opts.ssl_mode(postgres_ssl_mode(&final_config)?);

            if let Some(ca) = &final_config.ssl_ca_path {
                opts = opts.ssl_root_cert(ca);
            }
            if let Some(cert) = &final_config.ssl_cert_path {
                opts = opts.ssl_client_cert(cert);
            }
            if let Some(key) = &final_config.ssl_key_path {
                opts = opts.ssl_client_key(key);
            }
        }

        let pool = sqlx::postgres::PgPoolOptions::new()
            .max_connections(5)
            .acquire_timeout(Duration::from_secs(5))
            .connect_with(opts)
            .await?;

        let previous = self.postgres_pools.lock().await.insert(config.id, pool);
        close_pool(previous).await;
        let mut tunnels = self.tunnels.lock().await;
        tunnels.remove(&config.id);
        if let Some(tunnel) = tunnel {
            tunnels.insert(config.id, SshRoute::Tunnel(tunnel));
        }
        drop(tunnels);

        Ok(())
    }

    async fn connect_mysql(
        &self,
        config: ConnectionConfig,
        password: Option<String>,
    ) -> Result<()> {
        let mut final_config = config.clone();

        let tunnel = if config.ssh_enabled {
            let tunnel = ssh_tunnel::open(&config).await?;
            final_config.host = Some("127.0.0.1".to_string());
            final_config.port = Some(tunnel.local_port);
            Some(tunnel)
        } else {
            None
        };

        let host = final_config.host.as_deref().unwrap_or("localhost");
        let port = final_config.port.unwrap_or(3306);
        let user = final_config.username.as_deref().unwrap_or("root");
        let db = final_config.database.as_deref().unwrap_or("");
        let pass = password.unwrap_or_default();

        let mut opts = MySqlConnectOptions::new()
            .host(host)
            .port(port)
            .username(user)
            .password(&pass)
            .database(db);

        opts = opts.ssl_mode(mysql_ssl_mode(&final_config)?);
        if final_config.ssl_enabled {
            if let Some(ca) = &final_config.ssl_ca_path {
                opts = opts.ssl_ca(ca);
            }
            if let Some(cert) = &final_config.ssl_cert_path {
                opts = opts.ssl_client_cert(cert);
            }
            if let Some(key) = &final_config.ssl_key_path {
                opts = opts.ssl_client_key(key);
            }
        }

        let pool = sqlx::mysql::MySqlPoolOptions::new()
            .max_connections(5)
            .acquire_timeout(Duration::from_secs(5))
            .connect_with(opts)
            .await?;

        let previous = self.mysql_pools.lock().await.insert(config.id, pool);
        close_pool(previous).await;
        let mut tunnels = self.tunnels.lock().await;
        tunnels.remove(&config.id);
        if let Some(tunnel) = tunnel {
            tunnels.insert(config.id, SshRoute::Tunnel(tunnel));
        }
        drop(tunnels);

        Ok(())
    }

    async fn connect_redis(&self, config: &ConnectionConfig, password: Option<&str>) -> Result<()> {
        let mut target = config.clone();
        let tunnel = if config.ssh_enabled {
            let tunnel = ssh_tunnel::open(config).await?;
            target.host = Some("127.0.0.1".to_string());
            Some(tunnel)
        } else {
            None
        };
        let port = tunnel.as_ref().map(|tunnel| tunnel.local_port).unwrap_or(config.port.unwrap_or(6379));
        let session = redis_adapter::connect(&target, password, port).await?;
        self.redis_sessions.lock().await.insert(config.id, Arc::new(session));
        let mut tunnels = self.tunnels.lock().await;
        tunnels.remove(&config.id);
        if let Some(tunnel) = tunnel {
            tunnels.insert(config.id, SshRoute::Tunnel(tunnel));
        }
        Ok(())
    }

    pub(super) async fn redis_session(&self, id: &Uuid) -> Result<Arc<redis_adapter::Session>> {
        self.redis_sessions.lock().await.get(id).cloned()
            .ok_or_else(|| anyhow!("The Redis connection is not open. Connect again."))
    }

    /// One driver client for the saved connection, shared by its tabs. Over SSH the bridge, or
    /// the forward of the direct route, stays with the connection and closes with it.
    async fn connect_mongo(&self, config: &ConnectionConfig, password: Option<&str>) -> Result<()> {
        let route = config.mongo.as_ref().map(|settings| settings.route).unwrap_or_default();
        let (reach, kept) = match (config.ssh_enabled, route) {
            (false, _) => (mongo_adapter::Reach::Plain, None),
            (true, MongoRoute::ReplicaSet) => {
                let bridge = socks_bridge::open(SshSession::open(config).await?).await?;
                let reach = mongo_adapter::Reach::Socks { port: bridge.port, username: bridge.username.clone(), password: bridge.password.clone() };
                (reach, Some(SshRoute::Bridge(bridge)))
            }
            (true, MongoRoute::Direct) => {
                let (host, port) = mongo_adapter::first_host(config)?;
                let target = ConnectionConfig { host: Some(host), port: Some(port), ..config.clone() };
                let tunnel = ssh_tunnel::open(&target).await?;
                (mongo_adapter::Reach::Forward { port: tunnel.local_port }, Some(SshRoute::Tunnel(tunnel)))
            }
        };
        let session = mongo_adapter::connect(config, password, &reach).await?;
        self.mongo_sessions.lock().await.insert(config.id, Arc::new(session));
        let mut tunnels = self.tunnels.lock().await;
        tunnels.remove(&config.id);
        if let Some(kept) = kept {
            tunnels.insert(config.id, kept);
        }
        Ok(())
    }

    pub(super) async fn mongo_session(&self, id: &Uuid) -> Result<Arc<mongo_adapter::Session>> {
        self.mongo_sessions.lock().await.get(id).cloned()
            .ok_or_else(|| anyhow!("The MongoDB connection is not open. Connect again."))
    }

    async fn connect_sqlite(&self, config: ConnectionConfig) -> Result<()> {
        let db_path = config
            .database
            .clone()
            .ok_or_else(|| anyhow!("Path required for SQLite"))?;
        let in_memory = db_path == ":memory:";
        let options = SqliteConnectOptions::new().filename(db_path);
        let mut pool = sqlx::sqlite::SqlitePoolOptions::new().max_connections(1);
        if in_memory {
            // The pool replaces idle connections, and this one holds the whole database.
            pool = pool.idle_timeout(None).max_lifetime(None);
        }
        let pool = pool
            .acquire_timeout(Duration::from_secs(5))
            .connect_with(options)
            .await
            .map_err(|e| anyhow!("Failed to connect to SQLite: {}", e))?;

        let previous = self.sqlite_pools.lock().await.insert(config.id, pool);
        close_pool(previous).await;
        Ok(())
    }

    async fn open_duckdb(&self, config: &ConnectionConfig) -> Result<()> {
        let path = config.database.as_deref().ok_or_else(|| anyhow!("DuckDB file path is required"))?;
        self.close_duckdb(&config.id).await;
        let database = DuckDbDatabase::open(path, config.safety_mode == SafetyMode::Safe).await?;
        self.duckdb_databases.lock().await.insert(config.id, database);
        Ok(())
    }

    /// Returns once the file is closed, unless another connection uses it too.
    async fn close_duckdb(&self, id: &Uuid) {
        if let Some(database) = self.duckdb_databases.lock().await.remove(id) {
            tokio::task::spawn_blocking(move || drop(database)).await.ok();
        }
    }

    pub async fn duckdb(&self, id: &Uuid) -> Result<Arc<DuckDbDatabase>> {
        self.duckdb_databases.lock().await.get(id).cloned()
            .ok_or_else(|| anyhow!("The DuckDB file is not open. Connect again."))
    }

    pub async fn switch_database(&self, id: &Uuid, db_name: &str) -> Result<()> {
        let _guard = self.change_guard(id).await?;
        self.require_no_open_transaction(id).await?;
        let config = {
            let configs = self.configs.lock().await;
            configs
                .get(id)
                .cloned()
                .ok_or_else(|| anyhow!("Connection config not found"))?
        };
        let password = {
            let passwords = self.passwords.lock().await;
            passwords.get(id).cloned().flatten()
        };

        let mut new_config = config.clone();
        new_config.database = Some(db_name.to_string());

        let result = match new_config.db_type {
            DatabaseType::Postgres => {
                self.connect_postgres(new_config.clone(), password.clone())
                    .await
            }
            DatabaseType::MySql => {
                self.connect_mysql(new_config.clone(), password.clone())
                    .await
            }
            DatabaseType::Sqlite => Err(anyhow!(
                "SQLite does not support switching databases within the same file connection."
            )),
            DatabaseType::DuckDb if db_name == config.database.as_deref().unwrap_or_default() => {
                Ok(())
            }
            DatabaseType::DuckDb => Err(anyhow!("DuckDB file connections cannot switch databases")),
            DatabaseType::SqlServer => Err(anyhow!("Create a separate SQL Server connection for another database")),
            DatabaseType::ClickHouse => Err(anyhow!("Create a separate ClickHouse connection for another database")),
            // Nothing to reopen: requests name their database. The index is the default for new tabs.
            DatabaseType::Redis => {
                let count = self.redis_session(id).await?.database_count;
                match db_name.parse::<u32>() {
                    Ok(index) if index < count => Ok(()),
                    _ => Err(anyhow!("Redis database {db_name} does not exist. This server has databases 0 to {}.", count - 1)),
                }
            }
            // As Redis: the name only becomes the default for new tabs.
            DatabaseType::MongoDb => {
                self.mongo_session(id).await.and_then(|_| mongo_adapter::check_database_name(db_name))
            }
        };

        if result.is_ok() {
            // The tabs are still connected to the previous database.
            self.close_tab_sessions(id).await;
            // Update stored config after successful switch

            {
                let mut configs = self.configs.lock().await;
                configs.insert(*id, new_config);
            }
            {
                let mut passwords = self.passwords.lock().await;
                passwords.insert(*id, password);
            }
        }

        result
    }

    pub async fn disconnect(&self, id: &Uuid) -> Result<()> {
        self.cancel_queries(id).await;
        // Reads have stopped by now, so only an import, export or save can still hold this.
        let waiting = self.context_lock(id).await.write_owned();
        let _guard = tokio::time::timeout(Duration::from_secs(10), waiting).await.map_err(|_| {
            anyhow!("A change is still being saved on this connection. Wait for it to finish, then disconnect.")
        })?;
        {
            let mut configs = self.configs.lock().await;
            configs.remove(id);
        }
        {
            let mut passwords = self.passwords.lock().await;
            passwords.remove(id);
        }
        self.close_tab_sessions(id).await;
        self.close_redis_consoles(id).await;
        let postgres = self.postgres_pools.lock().await.remove(id);
        let mysql = self.mysql_pools.lock().await.remove(id);
        let sqlite = self.sqlite_pools.lock().await.remove(id);
        self.clickhouse_sessions.lock().await.remove(id);
        // Dropping the session closes its connections.
        self.redis_sessions.lock().await.remove(id);
        self.mongo_sessions.lock().await.remove(id);
        self.close_duckdb(id).await;
        close_pool(postgres).await;
        close_pool(mysql).await;
        close_pool(sqlite).await;
        self.tunnels.lock().await.remove(id);
        Ok(())
    }

    /// A copy of the pool map. Pools are shared handles, so this is cheap, and it means no
    /// caller can hold the map's lock while it waits for a database.
    pub async fn get_postgres_pools(&self) -> HashMap<Uuid, Pool<Postgres>> {
        self.postgres_pools.lock().await.clone()
    }

    pub async fn get_config(&self, id: &Uuid) -> Result<ConnectionConfig> {
        self.configs
            .lock()
            .await
            .get(id)
            .cloned()
            .ok_or_else(|| anyhow!("Connection config not found"))
    }

    pub async fn sql_server_session(&self, id: &Uuid) -> Result<sql_server_adapter::Session> {
        let (config, password) = {
            let configs = self.configs.lock().await;
            let config = configs.get(id).cloned().ok_or_else(|| anyhow!("Connection not found"))?;
            let password = self.passwords.lock().await.get(id).cloned().flatten();
            (config, password)
        };
        if !matches!(config.db_type, DatabaseType::SqlServer) {
            return Err(anyhow!("Not a SQL Server connection"));
        }
        sql_server_adapter::connect(&config, password.as_deref()).await
    }

    pub(super) async fn clickhouse_session(&self, id: &Uuid) -> Result<clickhouse_adapter::Session> {
        self.clickhouse_sessions.lock().await.get(id).cloned()
            .ok_or_else(|| anyhow!("ClickHouse connection is not open"))
    }

    pub async fn get_mysql_pools(&self) -> HashMap<Uuid, Pool<MySql>> {
        self.mysql_pools.lock().await.clone()
    }

    pub async fn get_sqlite_pools(&self) -> HashMap<Uuid, Pool<Sqlite>> {
        self.sqlite_pools.lock().await.clone()
    }
}

#[cfg(test)]
mod context_tests {
    use super::ConnectionManager;
    use tokio::time::{timeout, Duration};
    use uuid::Uuid;

    #[tokio::test]
    async fn disconnecting_stops_a_long_read_at_once() {
        let manager = ConnectionManager::new();
        let id = Uuid::new_v4();
        let read = manager.until_closed(&id, async {
            let _guard = manager.execution_guard(&id).await;
            std::future::pending::<anyhow::Result<()>>().await
        });
        let disconnect = async {
            tokio::time::sleep(Duration::from_millis(20)).await;
            manager.disconnect(&id).await
        };
        let (read, disconnected) = timeout(Duration::from_secs(1), async { tokio::join!(read, disconnect) }).await.unwrap();
        assert!(read.unwrap_err().to_string().contains("closed"));
        disconnected.unwrap();
    }

    #[tokio::test]
    async fn connection_switch_waits_for_an_active_execution() {
        let manager = ConnectionManager::new();
        let connection_id = Uuid::new_v4();
        let running = manager.execution_guard(&connection_id).await;
        let lock = manager.context_lock(&connection_id).await;
        assert!(
            timeout(Duration::from_millis(10), lock.clone().write_owned())
                .await
                .is_err()
        );
        drop(running);
        assert!(timeout(Duration::from_secs(1), lock.write_owned())
            .await
            .is_ok());
    }
}

#[cfg(test)]
mod connection_tests {
    use super::*;
    use serde_json::json;

    fn config() -> ConnectionConfig {
        serde_json::from_value(json!({
            "id": Uuid::new_v4(), "name": "test", "db_type": "MySql",
            "host": "db.example.com", "port": 3306, "username": "user", "database": "app",
            "ssl_enabled": true, "ssl_mode": "verify-full", "ssl_ca_path": null,
            "ssl_cert_path": null, "ssl_key_path": null, "ssh_enabled": false,
            "ssh_host": null, "ssh_port": null, "ssh_username": null,
            "ssh_auth_method": null, "ssh_password": null, "ssh_private_key_path": null,
            "environment": "production", "color_tag": null, "safety_mode": "Alert"
        }))
        .unwrap()
    }

    #[test]
    fn sql_server_requires_a_named_database_and_verified_tls_without_ssh() {
        let mut connection = config();
        connection.db_type = DatabaseType::SqlServer;
        connection.port = Some(1433);
        assert!(validate_connection_config(&connection).is_ok());
        let mut invalid = connection.clone();
        invalid.ssl_enabled = false;
        assert!(validate_connection_config(&invalid).is_err());
        invalid.ssl_enabled = true;
        invalid.ssl_mode = Some("require".into());
        assert!(validate_connection_config(&invalid).is_err());
        invalid.ssl_mode = Some("verify-full".into());
        invalid.ssh_enabled = true;
        assert!(validate_connection_config(&invalid).is_err());
        connection.database = None;
        assert!(validate_connection_config(&connection).is_err());
    }

    #[tokio::test]
    async fn ssh_connect_and_test_require_a_trusted_key_for_each_network_driver() {
        let manager = ConnectionManager::new();
        for db_type in [DatabaseType::MySql, DatabaseType::Postgres] {
            let mut connection = config();
            assert!(connection.ssh_host_fingerprint.is_none());
            connection.db_type = db_type;
            connection.ssl_enabled = false;
            connection.ssh_enabled = true;
            connection.ssh_host = Some("unverified.invalid".into());
            connection.ssh_username = Some("user".into());

            let connect_error = manager.connect(connection.clone(), None).await.unwrap_err();
            let test_error = manager.test_connection(connection, None).await.unwrap_err();
            assert!(connect_error.to_string().contains("not verified"));
            assert!(test_error.to_string().contains("not verified"));
        }
    }

    #[tokio::test]
    async fn changing_a_live_connection_to_production_revokes_ai_until_reapproved() {
        let manager = ConnectionManager::new();
        let mut connection = config();
        connection.environment = Some("dev".into());
        connection.ai_enabled = Some(true);
        let id = connection.id;
        manager.configs.lock().await.insert(id, connection);

        assert!(manager.authorize_ai(&id).await.is_ok());
        assert!(!manager
            .set_ai_metadata(&id, "production".into(), Some(true))
            .await
            .unwrap());
        assert!(manager.authorize_ai(&id).await.is_err());
        assert!(manager
            .set_ai_metadata(&id, "production".into(), Some(true))
            .await
            .unwrap());
        assert!(manager.authorize_ai(&id).await.is_ok());
    }

    #[test]
    fn fresh_production_opt_in_is_not_a_tag_transition() {
        let mut new_connection = config();
        new_connection.ai_enabled = Some(true);
        revoke_ai_on_production_transition(None, &mut new_connection);
        assert!(new_connection.ai_allowed());

        let mut previous = config();
        previous.environment = Some("dev".into());
        revoke_ai_on_production_transition(Some(&previous), &mut new_connection);
        assert!(!new_connection.ai_allowed());
    }

    fn mongo() -> ConnectionConfig {
        let mut connection = config();
        connection.db_type = DatabaseType::MongoDb;
        connection.port = Some(27017);
        connection.username = None;
        connection.database = None;
        connection.ssl_enabled = false;
        connection.ssl_mode = None;
        connection
    }

    #[test]
    fn mongodb_is_checked_by_its_own_rules() {
        assert!(validate_connection_config(&mongo()).is_ok());
        let mut ldap = mongo();
        ldap.mongo = Some(crate::core::MongoSettings { auth: crate::core::MongoAuth::Ldap, ..Default::default() });
        ldap.username = Some("alice".into());
        assert_eq!(validate_connection_config(&ldap).unwrap_err().to_string(), "LDAP sends the password as plain text. Turn on TLS.");
    }

    #[tokio::test]
    async fn each_kind_of_connection_refuses_the_other_kinds_of_driver() {
        let manager = ConnectionManager::new();
        let mongo = mongo();
        let id = mongo.id;
        manager.configs.lock().await.insert(id, mongo);
        let message = |error: Option<anyhow::Error>| error.unwrap().to_string();
        assert_eq!(message(manager.sql_driver(&id).await.err()), "This connection does not use SQL.");
        assert_eq!(message(manager.key_value_driver(&id).await.err()), "This connection does not hold keys and values.");
        assert_eq!(message(manager.document_driver(&id).await.err()), "The MongoDB connection is not open. Connect again.");
        assert_eq!(message(manager.driver(&id).await.err()), "The MongoDB connection is not open. Connect again.");
        assert_eq!(manager.execution_context(&id).await.unwrap().0, "");

        let redis = redis();
        let redis_id = redis.id;
        manager.configs.lock().await.insert(redis_id, redis);
        assert_eq!(message(manager.document_driver(&redis_id).await.err()), "This connection does not hold documents.");
    }

    fn redis() -> ConnectionConfig {
        let mut connection = config();
        connection.db_type = DatabaseType::Redis;
        connection.port = Some(6379);
        connection.username = None;
        connection.database = None;
        connection.ssl_enabled = false;
        connection.ssl_mode = None;
        connection
    }

    #[test]
    fn redis_needs_no_user_or_database() {
        assert!(validate_connection_config(&redis()).is_ok());
        let mut connection = redis();
        connection.username = Some(String::new());
        connection.database = Some("3".into());
        assert!(validate_connection_config(&connection).is_ok());
        connection.host = Some(" ".into());
        assert!(validate_connection_config(&connection).is_err());
        let mut connection = redis();
        connection.port = Some(0);
        assert!(validate_connection_config(&connection).is_err());
    }

    #[test]
    fn redis_database_is_a_number() {
        let mut connection = redis();
        connection.database = Some("x".into());
        assert!(validate_connection_config(&connection).unwrap_err().to_string().contains("Database index"));
    }

    #[test]
    fn redis_refuses_tls_over_ssh() {
        let mut connection = redis();
        connection.ssl_enabled = true;
        assert!(validate_connection_config(&connection).is_ok());
        connection.ssh_enabled = true;
        connection.ssh_host = Some("bastion.example.com".into());
        connection.ssh_username = Some("user".into());
        assert_eq!(
            validate_connection_config(&connection).unwrap_err().to_string(),
            "TLS over SSH is not supported for Redis yet: the tunnel ends at localhost, so the server certificate cannot be checked. Use one or the other."
        );
        connection.ssl_enabled = false;
        assert!(validate_connection_config(&connection).is_ok());
        connection.ssh_username = None;
        assert!(validate_connection_config(&connection).unwrap_err().to_string().contains("SSH user"));
    }

    #[test]
    fn mysql_verify_full_requires_identity_verification() {
        assert!(matches!(
            mysql_ssl_mode(&config()).unwrap(),
            MySqlSslMode::VerifyIdentity
        ));
    }

    #[test]
    fn postgres_invalid_tls_mode_never_downgrades_to_plaintext() {
        let mut connection = config();
        connection.db_type = DatabaseType::Postgres;
        connection.ssl_mode = Some("invalid".to_string());
        assert!(postgres_ssl_mode(&connection).is_err());

        connection.ssl_mode = Some("verify-full".to_string());
        connection.ssh_enabled = true;
        assert!(validate_connection_config(&connection)
            .unwrap_err()
            .to_string()
            .contains("Verify-full over SSH"));
    }

    #[test]
    fn invalid_connection_fields_fail_before_network_access() {
        let mut invalid = config();
        invalid.port = Some(0);
        assert!(validate_connection_config(&invalid)
            .unwrap_err()
            .to_string()
            .contains("port"));

        invalid.port = Some(3306);
        invalid.ssh_enabled = true;
        invalid.ssl_mode = Some("verify-ca".to_string());
        assert!(validate_connection_config(&invalid)
            .unwrap_err()
            .to_string()
            .contains("SSH host"));
    }

    #[tokio::test]
    async fn test_and_connect_share_preflight_validation() {
        let manager = ConnectionManager::new();
        let mut invalid = config();
        invalid.port = Some(0);
        let tested = manager
            .test_connection(invalid.clone(), None)
            .await
            .unwrap_err();
        let connected = manager.connect(invalid, None).await.unwrap_err();
        assert_eq!(tested.to_string(), connected.to_string());
    }

    #[tokio::test]
    async fn reconnecting_sqlite_closes_the_previous_pool() {
        let manager = ConnectionManager::new();
        let mut connection = config();
        connection.db_type = DatabaseType::Sqlite;
        connection.database = Some(":memory:".to_string());
        connection.ssl_enabled = false;
        manager.connect(connection.clone(), None).await.unwrap();
        let original = manager
            .sqlite_pools
            .lock()
            .await
            .get(&connection.id)
            .unwrap()
            .clone();

        manager.connect(connection.clone(), None).await.unwrap();
        assert!(original.is_closed());
        assert!(manager
            .sqlite_pools
            .lock()
            .await
            .contains_key(&connection.id));
        manager.disconnect(&connection.id).await.unwrap();
    }

    #[tokio::test]
    async fn sqlite_filename_with_url_fragment_character_is_not_parsed_as_uri() {
        let path = std::env::temp_dir().join(format!("sqlmate#probe-{}.db", Uuid::new_v4()));
        let seed = SqlitePool::connect_with(
            SqliteConnectOptions::new()
                .filename(&path)
                .create_if_missing(true),
        )
        .await
        .unwrap();
        seed.close().await;

        let manager = ConnectionManager::new();
        let mut connection = config();
        connection.db_type = DatabaseType::Sqlite;
        connection.database = Some(path.to_string_lossy().into_owned());
        connection.ssl_enabled = false;
        manager.connect(connection.clone(), None).await.unwrap();
        manager.disconnect(&connection.id).await.unwrap();
        std::fs::remove_file(path).unwrap();
    }
}
