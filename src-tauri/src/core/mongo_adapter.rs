//! Connections to MongoDB: one driver client for each saved connection.
//!
//! The driver brings its own TLS (aws-lc-rs, passed to rustls explicitly), so ring stays the
//! process default for every other engine.
use crate::core::document::{ServerInfo, Topology};
use crate::core::{ConnectionConfig, MongoAuth, MongoRoute, MongoSettings};
use anyhow::{anyhow, bail, Result};
use base64::Engine;
use bson::{doc, Document};
use mongodb::error::{CommandError, ErrorKind};
use mongodb::options::{AuthMechanism, ClientOptions, Credential, ServerAddress, Socks5Proxy, Tls, TlsOptions};
use mongodb::Client;
use rustls::pki_types::CertificateDer;
use serde::Deserialize;
use std::collections::HashMap;
use std::io::Write;
use std::path::PathBuf;
use std::sync::{LazyLock, OnceLock};
use std::time::Duration;

pub const DEFAULT_PORT: u16 = 27017;
/// How long the driver looks for a usable server before an operation fails.
const SELECTION_TIMEOUT: Duration = Duration::from_secs(10);
const APP_NAME: &str = "SQLMate";
const EXTERNAL: &str = "$external";
const SYSTEM_ROOTS: &str = "mongodb-system-roots.pem";

pub const OLD_SERVER: &str = "This server is older than MongoDB 4.4 (or is Amazon DocumentDB 3.6/4.0). SQLMate supports MongoDB 4.4 and newer.";
pub const NEW_SERVER: &str = "This server is newer than this version of SQLMate can talk to. Update SQLMate.";

/// Which connection-string options the Options field may hold, and why the others are refused.
/// The connect form reads the same file, so it can say the same before connecting.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct OptionRules {
    allowed: Vec<String>,
    refused: Vec<Refusal>,
    /// Besides letters and digits.
    value_characters: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Refusal {
    names: Vec<String>,
    reason: String,
}

static RULES: LazyLock<OptionRules> = LazyLock::new(|| {
    serde_json::from_str(include_str!("../../../src/shared/mongoOptions.json")).expect("checked by a test")
});

fn refusal(option: &str) -> Option<&'static str> {
    RULES
        .refused
        .iter()
        .find(|rule| rule.names.iter().any(|name| name.eq_ignore_ascii_case(option)))
        .map(|rule| rule.reason.as_str())
}

/// TLS over SSH is allowed only when the certificate is checked against the real host name.
/// MongoDB's SOCKS5 route qualifies; single-port forwards do not.
pub const TLS_OVER_FORWARD: &str = "TLS over SSH is only possible with the Replica set route: in Single host mode the tunnel ends at localhost, so the certificate cannot be checked.";

/// How the driver reaches the servers.
pub enum Reach {
    /// Straight to the hosts.
    Plain,
    /// Every connection through the SSH bridge on this port, by the servers' own names, so the
    /// driver finds every member and checks TLS against each one's name.
    Socks { port: u16, username: String, password: String },
    /// One forwarded port to the first host, as a direct connection to that server only.
    Forward { port: u16 },
}

/// One driver client, which pools its own connections, for one saved connection.
pub struct Session {
    pub client: Client,
    pub server: ServerInfo,
    /// Listed instead when this user may not list databases.
    pub fallback_databases: Vec<String>,
    /// The open result of each console tab, for More and `it`. Dropping a cursor closes it on the
    /// server, so closing the tab or the connection closes these.
    pub consoles: tokio::sync::Mutex<HashMap<uuid::Uuid, ConsoleCursor>>,
    /// Per console tab, the last More's query id and the id of the statement whose result it
    /// read. MongoDB's later batches carry the statement's comment, so Stop on More kills by that.
    pub more_ids: std::sync::Mutex<HashMap<uuid::Uuid, (uuid::Uuid, uuid::Uuid)>>,
}

/// A console find or aggregate with documents still to show.
pub struct ConsoleCursor {
    pub cursor: mongodb::Cursor<bson::RawDocumentBuf>,
    /// Read from the cursor but past the last batch's byte budget: shown first next time.
    pub pending: Option<bson::RawDocumentBuf>,
    /// The statement that opened the result; its comment marks every later batch.
    pub query_id: uuid::Uuid,
}

impl Session {
    /// Closes a console tab's open result.
    pub async fn close_console(&self, tab: &uuid::Uuid) {
        self.consoles.lock().await.remove(tab);
        self.more_ids.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).remove(tab);
    }

    /// The statement whose result a More with this query id is reading, if any.
    pub fn more_statement(&self, query_id: uuid::Uuid) -> Option<uuid::Uuid> {
        let ids = self.more_ids.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        ids.values().find(|(more, _)| *more == query_id).map(|(_, statement)| *statement)
    }
}

/// `config.host` holds one host, a list `h1:27017,h2`, or with SRV one name.
pub async fn connect(config: &ConnectionConfig, password: Option<&str>, reach: &Reach) -> Result<Session> {
    let ca_file = match non_empty(&config.ssl_ca_path) {
        Some(ca) => Some(PathBuf::from(ca)),
        None if config.ssl_enabled => system_roots()?,
        None => None,
    };
    let options = client_options(config, password, ca_file, reach).await?;
    let attempt = Attempt::of(&options);
    let client = Client::with_options(options).map_err(|error| describe(error, &attempt))?;
    let admin = client.database("admin");
    let hello = match admin.run_command(doc! { "hello": 1 }).await {
        // `hello` arrived in 4.4.2; earlier 4.4 releases only answer `isMaster`.
        Err(error) if command_code(&error) == Some(59) => admin.run_command(doc! { "isMaster": 1 }).await,
        other => other,
    }
    .map_err(|error| describe(error, &attempt))?;
    let build = admin.run_command(doc! { "buildInfo": 1 }).await.map_err(|error| describe(error, &attempt))?;
    Ok(Session { client, server: server_info(&hello, &build), fallback_databases: fallback_databases(config), consoles: Default::default(), more_ids: Default::default() })
}

/// Everything that can be checked without the network, so the form can say it at once.
pub fn validate(config: &ConnectionConfig) -> Result<()> {
    let settings = settings(config);
    if host(config).is_empty() {
        bail!("Database host is required");
    }
    if config.port == Some(0) {
        bail!("Database port must be between 1 and 65535");
    }
    connection_uri(config)?;
    if let Some(database) = default_database(config) {
        check_database_name(database)?;
    }
    credential(config, None, None)?;
    match settings.auth {
        MongoAuth::Ldap if !config.ssl_enabled => bail!("LDAP sends the password as plain text. Turn on TLS."),
        MongoAuth::X509 if !config.ssl_enabled => bail!("X.509 signs in with a client certificate over TLS. Turn on TLS."),
        MongoAuth::X509 if non_empty(&config.ssl_cert_path).is_none() => {
            bail!("X.509 needs a client certificate. Choose the PEM file holding the certificate and its key.")
        }
        _ => {}
    }
    if config.ssl_enabled && non_empty(&config.ssl_key_path).is_some() {
        bail!("Use one PEM file holding the certificate and its key.");
    }
    if config.ssh_enabled && settings.route == MongoRoute::Direct {
        if settings.srv {
            bail!("SRV needs the Replica set route over SSH.");
        }
        if config.ssl_enabled {
            bail!(TLS_OVER_FORWARD);
        }
    }
    Ok(())
}

/// Where the direct route over SSH forwards to: the first host of the list, without brackets.
pub fn first_host(config: &ConnectionConfig) -> Result<(String, u16)> {
    let first = host_list(host(config), config.port.unwrap_or(DEFAULT_PORT))?.remove(0);
    let (name, port) = first.rsplit_once(':').ok_or_else(|| anyhow!("Host \"{first}\" has no port."))?;
    let name = name.strip_prefix('[').and_then(|name| name.strip_suffix(']')).unwrap_or(name);
    Ok((name.to_string(), port.parse()?))
}

fn srv_failure(message: &str, ssh: bool) -> String {
    if ssh {
        format!("{message} SRV records are looked up on this computer. If they exist only on the server's network, enter the hosts as a list instead.")
    } else {
        message.to_string()
    }
}

/// MongoDB refuses these characters in database names on every platform it runs on.
pub fn check_database_name(name: &str) -> Result<()> {
    if name.is_empty() || name.contains(['/', '\\', '.', '"', '$', ' ', '\0']) {
        bail!("A MongoDB database name cannot hold / \\ . \" $ or spaces.");
    }
    Ok(())
}

/// The connection string without user or password: those go into the credential, so no
/// character needs escaping and no error can repeat them.
fn connection_uri(config: &ConnectionConfig) -> Result<String> {
    let settings = settings(config);
    let host = host(config);
    let mut uri = if settings.srv {
        if host.contains([':', ',']) {
            bail!("An SRV connection takes one host name, without a port.");
        }
        check_host_characters(host)?;
        format!("mongodb+srv://{host}/")
    } else {
        format!("mongodb://{}/", host_list(host, config.port.unwrap_or(DEFAULT_PORT))?.join(","))
    };
    let options = check_options(settings.options.as_deref().unwrap_or_default())?;
    if !options.is_empty() {
        uri.push('?');
        uri.push_str(&options.join("&"));
    }
    Ok(uri)
}

/// `host:port` for each entry; entries without a port get `port`.
fn host_list(hosts: &str, port: u16) -> Result<Vec<String>> {
    hosts
        .split(',')
        .map(str::trim)
        .map(|entry| {
            if entry.is_empty() {
                bail!("The host list has an empty entry.");
            }
            check_host_characters(entry)?;
            if let Some(rest) = entry.strip_prefix('[') {
                let (address, after) = rest.split_once(']').ok_or_else(|| anyhow!("Host \"{entry}\" opens a bracket it does not close."))?;
                if address.is_empty() {
                    bail!("Host \"{entry}\" has no address.");
                }
                return match after.strip_prefix(':') {
                    None if after.is_empty() => Ok(format!("{entry}:{port}")),
                    Some(given) => check_port(entry, given).map(|_| entry.to_string()),
                    None => bail!("Host \"{entry}\" has text after the bracket."),
                };
            }
            match entry.matches(':').count() {
                0 => Ok(format!("{entry}:{port}")),
                1 => {
                    let (name, given) = entry.split_once(':').unwrap_or_default();
                    if name.is_empty() {
                        bail!("Host \"{entry}\" has no name.");
                    }
                    check_port(entry, given).map(|_| entry.to_string())
                }
                // A bare IPv6 address.
                _ => Ok(format!("[{entry}]:{port}")),
            }
        })
        .collect()
}

fn check_host_characters(host: &str) -> Result<()> {
    if !host.chars().all(|c| c.is_ascii_alphanumeric() || "-._:[]".contains(c)) {
        bail!("Host \"{host}\" may hold only letters, digits, '.', '-', '_', ':' and brackets.");
    }
    Ok(())
}

fn check_port(entry: &str, port: &str) -> Result<()> {
    match port.parse::<u16>() {
        Ok(port) if port > 0 => Ok(()),
        _ => bail!("The port in \"{entry}\" must be a number between 1 and 65535."),
    }
}

/// The Options field as checked `key=value` pairs, in the order written.
fn check_options(options: &str) -> Result<Vec<String>> {
    let text = options.trim();
    let text = text.strip_prefix('?').unwrap_or(text);
    text.split('&')
        .filter(|pair| !pair.is_empty())
        .map(|pair| {
            let (key, value) = pair
                .split_once('=')
                .ok_or_else(|| anyhow!("Options must look like key=value&key=value. \"{pair}\" has no \"=\"."))?;
            if let Some(reason) = refusal(key) {
                bail!("The option {key} cannot be used here. {reason}");
            }
            if !RULES.allowed.iter().any(|allowed| allowed.eq_ignore_ascii_case(key)) {
                bail!("The option {key} is unknown or not supported by SQLMate.");
            }
            if !value.chars().all(|c| c.is_ascii_alphanumeric() || RULES.value_characters.contains(c)) {
                let characters: Vec<String> = RULES.value_characters.chars().map(String::from).collect();
                bail!("The value of {key} may hold letters, digits and {}. Percent-encode other characters.", characters.join(" "));
            }
            Ok(pair.to_string())
        })
        .collect()
}

async fn client_options(config: &ConnectionConfig, password: Option<&str>, ca_file: Option<PathBuf>, reach: &Reach) -> Result<ClientOptions> {
    // SRV and TXT records are looked up here, on this computer, even over SSH.
    let mut options = ClientOptions::parse(connection_uri(config)?.as_str()).await.map_err(|error| match *error.kind {
        ErrorKind::DnsResolve { ref message, .. } => anyhow!(srv_failure(message, config.ssh_enabled)),
        _ => anyhow!("{}", error.kind),
    })?;
    match reach {
        Reach::Plain => {}
        Reach::Socks { port, username, password } => {
            options.socks5_proxy = Some(Socks5Proxy::builder().host("127.0.0.1").port(*port).authentication((username.clone(), password.clone())).build());
        }
        Reach::Forward { port } => {
            options.hosts = vec![ServerAddress::Tcp { host: "127.0.0.1".to_string(), port: Some(*port) }];
            options.direct_connection = Some(true);
        }
    }
    // The SRV records' TXT may name an auth database; the form's own wins.
    options.credential = credential(config, password, options.credential.take())?;
    options.tls = Some(tls(config, ca_file));
    options.app_name.get_or_insert_with(|| APP_NAME.to_string());
    options.server_selection_timeout.get_or_insert(SELECTION_TIMEOUT);
    options.default_database = default_database(config).map(str::to_string);
    Ok(options)
}

fn credential(config: &ConnectionConfig, password: Option<&str>, found: Option<Credential>) -> Result<Option<Credential>> {
    let settings = settings(config);
    let user = config.username.as_deref().map(str::trim).filter(|user| !user.is_empty());
    let required = || user.map(str::to_string).ok_or_else(|| anyhow!("Database user is required"));
    let mut credential = found.unwrap_or_default();
    match settings.auth {
        MongoAuth::None => {
            if user.is_some() {
                bail!("A user is set but Authentication is None. Choose Username and password, or clear the user.");
            }
            return Ok(None);
        }
        MongoAuth::Password => {
            credential.username = Some(required()?);
            credential.password = Some(password.unwrap_or_default().to_string());
            credential.mechanism = match settings.mechanism.as_deref().map(str::trim).filter(|name| !name.is_empty()) {
                None => None,
                Some("SCRAM-SHA-256") => Some(AuthMechanism::ScramSha256),
                Some("SCRAM-SHA-1") => Some(AuthMechanism::ScramSha1),
                Some(other) => bail!("The mechanism {other} is not supported. Use automatic, SCRAM-SHA-256 or SCRAM-SHA-1."),
            };
            if let Some(database) = non_empty(&settings.auth_database) {
                credential.source = Some(database.to_string());
            }
        }
        // The server takes the user name from the certificate.
        MongoAuth::X509 => {
            credential.username = user.map(str::to_string);
            credential.password = None;
            credential.mechanism = Some(AuthMechanism::MongoDbX509);
            credential.source = Some(EXTERNAL.to_string());
        }
        MongoAuth::Ldap => {
            credential.username = Some(required()?);
            credential.password = Some(password.unwrap_or_default().to_string());
            credential.mechanism = Some(AuthMechanism::Plain);
            credential.source = Some(EXTERNAL.to_string());
        }
    }
    Ok(Some(credential))
}

/// Never sets the driver's options that skip certificate or host name checks.
fn tls(config: &ConnectionConfig, ca_file: Option<PathBuf>) -> Tls {
    if !config.ssl_enabled {
        return Tls::Disabled;
    }
    let mut options = TlsOptions::default();
    options.ca_file_path = ca_file;
    options.cert_key_file_path = non_empty(&config.ssl_cert_path).map(PathBuf::from);
    Tls::Enabled(options)
}

static CACHE_FOLDER: OnceLock<PathBuf> = OnceLock::new();

/// Where connections keep the files they make. Set once at start-up, before any connection.
pub fn set_cache_folder(folder: PathBuf) {
    let _ = CACHE_FOLDER.set(folder);
}

fn cache_folder() -> Result<PathBuf> {
    if let Some(folder) = CACHE_FOLDER.get() {
        return Ok(folder.clone());
    }
    // Tests, or a start-up without a cache folder: a private folder for this process.
    let folder = tempfile::Builder::new().prefix("sqlmate-").tempdir()?.keep();
    Ok(CACHE_FOLDER.get_or_init(|| folder).clone())
}

/// The computer's trusted roots as one PEM file, for "System roots". The driver otherwise trusts
/// only the roots built into it, so company CAs installed on this computer would be refused.
/// `None` when none were found: the built-in roots are used then.
fn system_roots() -> Result<Option<PathBuf>> {
    let found = rustls_native_certs::load_native_certs();
    if found.certs.is_empty() {
        return Ok(None);
    }
    let folder = cache_folder()?;
    std::fs::create_dir_all(&folder)?;
    // Written beside the file and renamed over it, so no connection reads half a file.
    let mut file = tempfile::NamedTempFile::new_in(&folder)?;
    file.write_all(pem(&found.certs).as_bytes())?;
    let path = folder.join(SYSTEM_ROOTS);
    file.persist(&path)?;
    Ok(Some(path))
}

fn pem(certificates: &[CertificateDer]) -> String {
    let mut text = String::new();
    for certificate in certificates {
        text.push_str("-----BEGIN CERTIFICATE-----\n");
        let encoded = base64::engine::general_purpose::STANDARD.encode(certificate.as_ref());
        for line in encoded.as_bytes().chunks(64) {
            text.push_str(std::str::from_utf8(line).unwrap_or_default());
            text.push('\n');
        }
        text.push_str("-----END CERTIFICATE-----\n");
    }
    text
}

/// What a connection tried, for its error messages.
#[derive(Default)]
struct Attempt {
    mechanism: String,
    auth_database: String,
    timeout: Duration,
    /// Through the SSH bridge, which the driver calls its proxy.
    over_ssh: bool,
}

/// The driver calls the SSH bridge a proxy; the user never set one up.
const SSH_UNREACHABLE: &str = "The SSH server could not open a connection to that address. Check the hosts and ports as the SSH server sees them.";

impl Attempt {
    fn of(options: &ClientOptions) -> Self {
        let credential = options.credential.as_ref();
        let mechanism = credential.and_then(|credential| credential.mechanism.as_ref());
        let external = matches!(mechanism, Some(AuthMechanism::MongoDbX509 | AuthMechanism::Plain));
        Attempt {
            mechanism: mechanism.map(|mechanism| mechanism.as_str().to_string()).unwrap_or_else(|| "automatic".to_string()),
            auth_database: credential
                .and_then(|credential| credential.source.clone())
                .unwrap_or_else(|| if external { EXTERNAL } else { "admin" }.to_string()),
            timeout: options.server_selection_timeout.unwrap_or(SELECTION_TIMEOUT),
            over_ssh: options.socks5_proxy.is_some(),
        }
    }
}

fn describe(error: mongodb::error::Error, attempt: &Attempt) -> anyhow::Error {
    let failure = match error.kind.as_ref() {
        ErrorKind::ServerSelection { message, .. } => Failure::Selection(message),
        ErrorKind::Authentication { message, .. } | ErrorKind::Command(CommandError { code: 18, message, .. }) => {
            Failure::SignIn(message)
        }
        other => return anyhow!("{other}"),
    };
    explain(failure, attempt)
}

/// The driver errors that get a message of their own.
enum Failure<'a> {
    Selection(&'a str),
    SignIn(&'a str),
}

fn explain(failure: Failure, attempt: &Attempt) -> anyhow::Error {
    match failure {
        // The driver reports a server outside its wire versions as a selection failure.
        Failure::Selection(message) if message.contains("MongoDB Rust driver requires at least") => anyhow!(OLD_SERVER),
        Failure::Selection(message) if message.contains("MongoDB Rust driver only supports up to") => anyhow!(NEW_SERVER),
        Failure::Selection(message) => {
            let unreachable = if attempt.over_ssh && message.contains("connecting to a proxy host") { format!(" {SSH_UNREACHABLE}") } else { String::new() };
            anyhow!("{message} No server answered within {}.{unreachable}", seconds(attempt.timeout))
        }
        Failure::SignIn(message) => {
            anyhow!("Sign-in failed ({}, auth database {}): {message}", attempt.mechanism, attempt.auth_database)
        }
    }
}

fn seconds(duration: Duration) -> String {
    if duration.subsec_millis() == 0 {
        format!("{} s", duration.as_secs())
    } else {
        format!("{:.1} s", duration.as_secs_f64())
    }
}

fn command_code(error: &mongodb::error::Error) -> Option<i32> {
    match error.kind.as_ref() {
        ErrorKind::Command(CommandError { code, .. }) => Some(*code),
        _ => None,
    }
}

/// Error 13: this user may not run the command.
pub fn is_unauthorized(error: &mongodb::error::Error) -> bool {
    command_code(error) == Some(13)
}

/// Error 50: the command ran out of its `maxTimeMS`.
pub fn is_timeout(error: &mongodb::error::Error) -> bool {
    command_code(error) == Some(50)
}

fn server_info(hello: &Document, build: &Document) -> ServerInfo {
    let topology = if hello.get_str("msg").ok() == Some("isdbgrid") {
        Topology::Sharded
    } else if let Ok(name) = hello.get_str("setName") {
        Topology::ReplicaSet { name: name.to_string() }
    } else {
        Topology::Standalone
    };
    let wire_max = hello
        .get_i32("maxWireVersion")
        .ok()
        .or_else(|| hello.get_i64("maxWireVersion").ok().and_then(|wire| i32::try_from(wire).ok()))
        .unwrap_or_default();
    ServerInfo { version: build.get_str("version").unwrap_or_default().to_string(), wire_max, topology }
}

/// The default database and the database the user signs in to, when the user may not list
/// databases. `$external` holds no data and is left out.
fn fallback_databases(config: &ConnectionConfig) -> Vec<String> {
    let settings = settings(config);
    let auth_database = match settings.auth {
        MongoAuth::Password => Some(non_empty(&settings.auth_database).unwrap_or("admin")),
        MongoAuth::None | MongoAuth::X509 | MongoAuth::Ldap => None,
    };
    let mut databases: Vec<String> = Vec::new();
    for database in default_database(config).into_iter().chain(auth_database) {
        if !databases.iter().any(|known| known == database) {
            databases.push(database.to_string());
        }
    }
    databases
}

fn settings(config: &ConnectionConfig) -> MongoSettings {
    config.mongo.clone().unwrap_or_default()
}

fn host(config: &ConnectionConfig) -> &str {
    config.host.as_deref().map(str::trim).unwrap_or_default()
}

fn default_database(config: &ConnectionConfig) -> Option<&str> {
    non_empty(&config.database)
}

fn non_empty(value: &Option<String>) -> Option<&str> {
    value.as_deref().map(str::trim).filter(|value| !value.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::{DatabaseType, MongoAuth, MongoRoute, MongoSettings};
    use mongodb::options::{AuthMechanism, Tls};
    use serde_json::json;

    fn mongo(host: &str, settings: MongoSettings) -> ConnectionConfig {
        let mut config: ConnectionConfig = serde_json::from_value(json!({
            "id": uuid::Uuid::new_v4(), "name": "test", "db_type": "MongoDb",
            "host": host, "port": null, "username": null, "database": null,
            "ssl_enabled": false, "ssl_mode": null, "ssl_ca_path": null,
            "ssl_cert_path": null, "ssl_key_path": null, "ssh_enabled": false,
            "ssh_host": null, "ssh_port": null, "ssh_username": null,
            "ssh_auth_method": null, "ssh_password": null, "ssh_private_key_path": null,
            "environment": null, "color_tag": null
        }))
        .unwrap();
        assert!(matches!(config.db_type, DatabaseType::MongoDb));
        config.mongo = Some(settings);
        config
    }

    fn with_options(options: &str) -> ConnectionConfig {
        mongo("db.example.com", MongoSettings { options: Some(options.into()), ..Default::default() })
    }

    fn password_login(user: &str) -> ConnectionConfig {
        let mut config = mongo("db.example.com", MongoSettings { auth: MongoAuth::Password, ..Default::default() });
        config.username = Some(user.into());
        config
    }

    fn error(config: &ConnectionConfig) -> String {
        validate(config).unwrap_err().to_string()
    }

    #[test]
    fn hosts_get_the_default_port_unless_they_name_one() {
        assert_eq!(connection_uri(&mongo("db.example.com", Default::default())).unwrap(), "mongodb://db.example.com:27017/");
        let mut list = mongo("h1:27018, h2", Default::default());
        list.port = Some(27019);
        assert_eq!(connection_uri(&list).unwrap(), "mongodb://h1:27018,h2:27019/");
        assert_eq!(connection_uri(&mongo("[::1]", Default::default())).unwrap(), "mongodb://[::1]:27017/");
        assert_eq!(connection_uri(&mongo("[::1]:27020", Default::default())).unwrap(), "mongodb://[::1]:27020/");
        assert_eq!(connection_uri(&mongo("::1", Default::default())).unwrap(), "mongodb://[::1]:27017/");
    }

    #[test]
    fn srv_takes_one_name_without_a_port() {
        let srv = |host: &str| mongo(host, MongoSettings { srv: true, ..Default::default() });
        assert_eq!(connection_uri(&srv("cluster0.ab1cd.mongodb.net")).unwrap(), "mongodb+srv://cluster0.ab1cd.mongodb.net/");
        for host in ["cluster0.mongodb.net:27017", "a.example.com,b.example.com"] {
            assert_eq!(error(&srv(host)), "An SRV connection takes one host name, without a port.", "{host}");
        }
    }

    #[test]
    fn options_are_appended_as_written() {
        assert_eq!(
            connection_uri(&with_options("?replicaSet=rs0&readPreference=secondaryPreferred&readPreferenceTags=dc:ny,rack:1")).unwrap(),
            "mongodb://db.example.com:27017/?replicaSet=rs0&readPreference=secondaryPreferred&readPreferenceTags=dc:ny,rack:1"
        );
        assert_eq!(connection_uri(&with_options("  ")).unwrap(), "mongodb://db.example.com:27017/");
    }

    #[test]
    fn each_refused_option_is_named_with_its_reason() {
        let refused = [
            ("tlsAllowInvalidCertificates=true", "SQLMate always checks the server's certificate and host name."),
            ("tlsAllowInvalidHostnames=true", "SQLMate always checks the server's certificate and host name."),
            ("TLSINSECURE=true", "SQLMate always checks the server's certificate and host name."),
            ("tlsDisableOCSPEndpointCheck=true", "SQLMate always checks the server's certificate and host name."),
            ("proxyHost=10.0.0.1", "SQLMate sets the proxy itself when the connection uses SSH."),
            ("proxyPort=1080", "SQLMate sets the proxy itself when the connection uses SSH."),
            ("proxyUsername=a", "SQLMate sets the proxy itself when the connection uses SSH."),
            ("proxyPassword=b", "SQLMate sets the proxy itself when the connection uses SSH."),
            ("authSource=admin", "Set it in the Auth database field."),
            ("authMechanism=MONGODB-AWS", "Choose it under Authentication."),
            ("authMechanismProperties=SERVICE_NAME:mongodb", "The sign-in methods that need it (AWS, OIDC, Kerberos) are not supported yet."),
            ("tls=true", "Turn TLS on or off with the TLS switch."),
            ("ssl=false", "Turn TLS on or off with the TLS switch."),
            ("tlsCAFile=/tmp/ca.pem", "Choose the CA file under TLS."),
            ("tlsCertificateKeyFile=/tmp/client.pem", "Choose the client certificate under TLS."),
            ("tlsCertificateKeyFilePassword=x", "Encrypted client keys are not supported yet."),
            ("compressors=zstd", "Compression is not available in SQLMate."),
        ];
        for (option, reason) in refused {
            let name = option.split('=').next().unwrap();
            assert_eq!(error(&with_options(option)), format!("The option {name} cannot be used here. {reason}"), "{option}");
        }
    }

    #[test]
    fn the_shared_option_rules_parse_and_do_not_overlap() {
        for rule in &RULES.refused {
            for name in &rule.names {
                assert!(!RULES.allowed.iter().any(|allowed| allowed.eq_ignore_ascii_case(name)), "{name}");
            }
        }
    }

    #[test]
    fn unknown_and_malformed_options_are_refused() {
        assert_eq!(error(&with_options("socketTimeoutMS=100")), "The option socketTimeoutMS is unknown or not supported by SQLMate.");
        assert_eq!(error(&with_options("replicaSet")), "Options must look like key=value&key=value. \"replicaSet\" has no \"=\".");
        assert_eq!(
            error(&with_options("appName=a#b")),
            "The value of appName may hold letters, digits and . _ ~ : , % -. Percent-encode other characters."
        );
    }

    #[test]
    fn hosts_cannot_smuggle_options_or_users() {
        for host in ["evil/?tlsInsecure=true", "user@db.example.com", "h1 h2", "h1?x=1", "h1:port"] {
            assert!(validate(&mongo(host, Default::default())).is_err(), "{host}");
        }
        assert_eq!(error(&mongo("h1,,h2", Default::default())), "The host list has an empty entry.");
    }

    #[test]
    fn the_uri_holds_neither_user_nor_password() {
        let mut config = password_login("app@corp");
        config.mongo.as_mut().unwrap().options = Some("replicaSet=rs0".into());
        let uri = connection_uri(&config).unwrap();
        assert!(!uri.contains('@') && !uri.contains("app"), "{uri}");
    }

    #[test]
    fn a_password_login_sets_user_mechanism_and_auth_database() {
        let mut config = password_login("app");
        let automatic = credential(&config, Some("s3cret"), None).unwrap().unwrap();
        assert_eq!(automatic.username.as_deref(), Some("app"));
        assert_eq!(automatic.password.as_deref(), Some("s3cret"));
        assert_eq!(automatic.mechanism, None);
        assert_eq!(automatic.source, None);
        for (name, mechanism) in [("SCRAM-SHA-256", AuthMechanism::ScramSha256), ("SCRAM-SHA-1", AuthMechanism::ScramSha1)] {
            let settings = config.mongo.as_mut().unwrap();
            settings.mechanism = Some(name.into());
            settings.auth_database = Some("reports".into());
            let chosen = credential(&config, Some("s3cret"), None).unwrap().unwrap();
            assert_eq!(chosen.mechanism, Some(mechanism));
            assert_eq!(chosen.source.as_deref(), Some("reports"));
        }
        config.mongo.as_mut().unwrap().mechanism = Some("MONGODB-AWS".into());
        assert_eq!(error(&config), "The mechanism MONGODB-AWS is not supported. Use automatic, SCRAM-SHA-256 or SCRAM-SHA-1.");
    }

    #[test]
    fn an_auth_source_from_srv_records_stays_unless_the_form_sets_one() {
        let config = password_login("app");
        let mut from_txt = Credential::default();
        from_txt.source = Some("admin2".into());
        let credential = credential(&config, Some("pw"), Some(from_txt)).unwrap().unwrap();
        assert_eq!(credential.source.as_deref(), Some("admin2"));
    }

    #[test]
    fn x509_and_ldap_sign_in_on_external() {
        let mut x509 = mongo("db.example.com", MongoSettings { auth: MongoAuth::X509, auth_database: Some("admin".into()), ..Default::default() });
        x509.ssl_enabled = true;
        x509.ssl_cert_path = Some("/tmp/client.pem".into());
        let credential_x509 = credential(&x509, Some("ignored"), None).unwrap().unwrap();
        assert_eq!(credential_x509.mechanism, Some(AuthMechanism::MongoDbX509));
        assert_eq!(credential_x509.source.as_deref(), Some("$external"));
        assert_eq!(credential_x509.password, None);
        assert!(validate(&x509).is_ok());

        let mut ldap = mongo("db.example.com", MongoSettings { auth: MongoAuth::Ldap, ..Default::default() });
        ldap.username = Some("alice".into());
        ldap.ssl_enabled = true;
        let credential_ldap = credential(&ldap, Some("pw"), None).unwrap().unwrap();
        assert_eq!(credential_ldap.mechanism, Some(AuthMechanism::Plain));
        assert_eq!(credential_ldap.source.as_deref(), Some("$external"));
        assert_eq!(credential_ldap.password.as_deref(), Some("pw"));
        assert!(validate(&ldap).is_ok());
    }

    #[test]
    fn sign_in_rules_are_checked_before_connecting() {
        let mut ldap = mongo("db.example.com", MongoSettings { auth: MongoAuth::Ldap, ..Default::default() });
        ldap.username = Some("alice".into());
        assert_eq!(error(&ldap), "LDAP sends the password as plain text. Turn on TLS.");

        let mut x509 = mongo("db.example.com", MongoSettings { auth: MongoAuth::X509, ..Default::default() });
        assert_eq!(error(&x509), "X.509 signs in with a client certificate over TLS. Turn on TLS.");
        x509.ssl_enabled = true;
        assert_eq!(error(&x509), "X.509 needs a client certificate. Choose the PEM file holding the certificate and its key.");

        assert_eq!(error(&password_login(" ")), "Database user is required");
        let mut stray_user = mongo("db.example.com", Default::default());
        stray_user.username = Some("app".into());
        assert_eq!(error(&stray_user), "A user is set but Authentication is None. Choose Username and password, or clear the user.");
        assert!(credential(&mongo("db.example.com", Default::default()), None, Some(Credential::default())).unwrap().is_none());
    }

    #[test]
    fn connection_fields_are_checked_before_connecting() {
        assert_eq!(error(&mongo(" ", Default::default())), "Database host is required");
        let mut port = mongo("db.example.com", Default::default());
        port.port = Some(0);
        assert_eq!(error(&port), "Database port must be between 1 and 65535");
        let mut key = mongo("db.example.com", Default::default());
        key.ssl_enabled = true;
        key.ssl_cert_path = Some("/tmp/client.pem".into());
        key.ssl_key_path = Some("/tmp/client.key".into());
        assert_eq!(error(&key), "Use one PEM file holding the certificate and its key.");
        let mut database = mongo("db.example.com", Default::default());
        database.database = Some("bad.name".into());
        assert_eq!(error(&database), "A MongoDB database name cannot hold / \\ . \" $ or spaces.");
        // An older saved connection without settings is a plain connection without sign-in.
        let mut bare = mongo("db.example.com", Default::default());
        bare.mongo = None;
        assert!(validate(&bare).is_ok());
    }

    #[test]
    fn tls_uses_the_ca_file_and_the_client_pem() {
        let mut config = mongo("db.example.com", Default::default());
        assert!(matches!(tls(&config, None), Tls::Disabled));
        config.ssl_enabled = true;
        config.ssl_cert_path = Some("/tmp/client.pem".into());
        let Tls::Enabled(options) = tls(&config, Some(PathBuf::from("/tmp/ca.pem"))) else { panic!("TLS is on") };
        assert_eq!(options.ca_file_path, Some(PathBuf::from("/tmp/ca.pem")));
        assert_eq!(options.cert_key_file_path, Some(PathBuf::from("/tmp/client.pem")));
        // With rustls the driver always checks the host name; it has no option to skip it.
        assert_eq!(options.allow_invalid_certificates, None);
    }

    #[tokio::test]
    async fn client_options_name_the_app_and_limit_server_selection() {
        let mut config = password_login("app");
        config.mongo.as_mut().unwrap().options = Some("replicaSet=rs0".into());
        config.database = Some("shop".into());
        let options = client_options(&config, Some("pw"), None, &Reach::Plain).await.unwrap();
        assert_eq!(options.app_name.as_deref(), Some("SQLMate"));
        assert_eq!(options.server_selection_timeout, Some(Duration::from_secs(10)));
        assert_eq!(options.repl_set_name.as_deref(), Some("rs0"));
        assert_eq!(options.default_database.as_deref(), Some("shop"));
        assert_eq!(options.credential.unwrap().username.as_deref(), Some("app"));
        assert!(matches!(options.tls, Some(Tls::Disabled)));

        config.mongo.as_mut().unwrap().options = Some("serverSelectionTimeoutMS=2500&appName=reports".into());
        let options = client_options(&config, Some("pw"), None, &Reach::Plain).await.unwrap();
        assert_eq!(options.server_selection_timeout, Some(Duration::from_millis(2500)));
        assert_eq!(options.app_name.as_deref(), Some("reports"));
    }

    fn over_ssh(host: &str, route: MongoRoute, srv: bool, tls: bool) -> ConnectionConfig {
        let mut config = mongo(host, MongoSettings { srv, route, ..Default::default() });
        config.ssh_enabled = true;
        config.ssl_enabled = tls;
        config
    }

    #[test]
    fn ssh_checks_tls_and_srv_against_the_route() {
        for (srv, tls) in [(false, false), (false, true), (true, false), (true, true)] {
            assert!(validate(&over_ssh("db.example.com", MongoRoute::ReplicaSet, srv, tls)).is_ok(), "srv {srv} tls {tls}");
        }
        assert!(validate(&over_ssh("db.example.com", MongoRoute::Direct, false, false)).is_ok());
        assert_eq!(error(&over_ssh("db.example.com", MongoRoute::Direct, true, false)), "SRV needs the Replica set route over SSH.");
        assert_eq!(error(&over_ssh("db.example.com", MongoRoute::Direct, false, true)), TLS_OVER_FORWARD);
        // Without SSH the route is not used.
        let mut plain = over_ssh("db.example.com", MongoRoute::Direct, false, true);
        plain.ssh_enabled = false;
        assert!(validate(&plain).is_ok());
    }

    #[test]
    fn the_direct_route_forwards_to_the_first_host() {
        let mut config = mongo("h1:27018,h2", Default::default());
        assert_eq!(first_host(&config).unwrap(), ("h1".to_string(), 27018));
        config.host = Some("db".into());
        config.port = Some(27099);
        assert_eq!(first_host(&config).unwrap(), ("db".to_string(), 27099));
        config.host = Some("[fd00::1]:27019,h2".into());
        assert_eq!(first_host(&config).unwrap(), ("fd00::1".to_string(), 27019));
    }

    #[tokio::test]
    async fn each_route_tells_the_driver_how_to_reach_the_servers() {
        let config = mongo("h1:27018,h2", Default::default());
        let plain = client_options(&config, None, None, &Reach::Plain).await.unwrap();
        assert!(plain.socks5_proxy.is_none() && plain.direct_connection.is_none());

        let socks = Reach::Socks { port: 40001, username: "u".into(), password: "p".into() };
        let options = client_options(&config, None, None, &socks).await.unwrap();
        let proxy = options.socks5_proxy.unwrap();
        assert_eq!((proxy.host.as_str(), proxy.port), ("127.0.0.1", Some(40001)));
        assert_eq!(proxy.authentication, Some(("u".to_string(), "p".to_string())));
        assert_eq!(options.hosts, plain.hosts, "the members keep their own names");

        let options = client_options(&config, None, None, &Reach::Forward { port: 40002 }).await.unwrap();
        assert_eq!(options.hosts, [ServerAddress::Tcp { host: "127.0.0.1".into(), port: Some(40002) }]);
        assert_eq!(options.direct_connection, Some(true));
        assert!(options.socks5_proxy.is_none());
    }

    #[test]
    fn a_failed_srv_lookup_over_ssh_says_where_it_was_looked_up() {
        assert_eq!(srv_failure("No DNS results.", false), "No DNS results.");
        assert_eq!(
            srv_failure("No DNS results.", true),
            "No DNS results. SRV records are looked up on this computer. If they exist only on the server's network, enter the hosts as a list instead."
        );
    }

    /// Without the driver's `socks5-proxy` feature a configured proxy is silently ignored, and SSH
    /// connections would go straight to the hosts.
    #[tokio::test]
    async fn the_driver_really_connects_through_the_proxy() {
        let proxy = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = proxy.local_addr().unwrap().port();
        let mut options = ClientOptions::parse("mongodb://unreachable.invalid:27017/").await.unwrap();
        options.server_selection_timeout = Some(Duration::from_secs(1));
        options.socks5_proxy = Some(mongodb::options::Socks5Proxy::builder().host("127.0.0.1").port(port).build());
        let client = Client::with_options(options).unwrap();
        let first_byte = tokio::spawn(async move {
            let (mut stream, _) = proxy.accept().await.unwrap();
            let mut byte = [0_u8; 1];
            tokio::io::AsyncReadExt::read_exact(&mut stream, &mut byte).await.unwrap();
            byte[0]
        });
        assert!(client.database("admin").run_command(doc! { "ping": 1 }).await.is_err());
        assert_eq!(tokio::time::timeout(Duration::from_secs(5), first_byte).await.unwrap().unwrap(), 0x05);
    }

    #[test]
    fn system_roots_are_written_as_pem_the_driver_can_read() {
        use rustls::pki_types::pem::PemObject;
        let certificates = [CertificateDer::from(vec![7_u8; 100]), CertificateDer::from(vec![9_u8; 3])];
        let text = pem(&certificates);
        assert!(text.lines().all(|line| line.len() <= 64), "{text}");
        let read: Vec<_> = CertificateDer::pem_slice_iter(text.as_bytes()).map(Result::unwrap).collect();
        assert_eq!(read, certificates);
    }

    #[test]
    fn servers_outside_the_drivers_range_get_a_plain_message() {
        // The driver's own wording, from `sdam/description/server.rs` in mongodb 3.11.0.
        let old = Failure::Selection("Server at 127.0.0.1:27017 reports wire version 7, but this version of the MongoDB Rust driver requires at least 9 (MongoDB 4.4).");
        assert_eq!(explain(old, &Attempt::default()).to_string(), OLD_SERVER);
        let new = Failure::Selection("Server at 127.0.0.1:27017 requires wire version 30, but this version of the MongoDB Rust driver only supports up to 29");
        assert_eq!(explain(new, &Attempt::default()).to_string(), NEW_SERVER);
    }

    #[test]
    fn sign_in_and_selection_errors_say_what_was_tried() {
        let attempt = Attempt { mechanism: "SCRAM-SHA-256".into(), auth_database: "admin".into(), timeout: Duration::from_secs(10), over_ssh: false };
        assert_eq!(
            explain(Failure::SignIn("SCRAM failure: Authentication failed."), &attempt).to_string(),
            "Sign-in failed (SCRAM-SHA-256, auth database admin): SCRAM failure: Authentication failed."
        );
        assert_eq!(
            explain(Failure::Selection("Server selection timeout: No available servers."), &attempt).to_string(),
            "Server selection timeout: No available servers. No server answered within 10 s."
        );
        let short = Attempt { timeout: Duration::from_millis(2500), ..attempt };
        assert!(explain(Failure::Selection("x"), &short).to_string().ends_with("within 2.5 s."));
    }

    #[test]
    fn a_server_the_ssh_server_cannot_reach_is_blamed_on_the_ssh_side() {
        // The driver's wording when the bridge answers "host unreachable".
        let message = "Server selection timeout: No available servers. Topology: { Servers: [ { Address: mongo9:1, Error: Kind: An error occurred when connecting to a proxy host: Error with reply: Host unreachable. } ] }";
        let over_ssh = Attempt { over_ssh: true, timeout: Duration::from_secs(3), ..Attempt::default() };
        assert_eq!(
            explain(Failure::Selection(message), &over_ssh).to_string(),
            format!("{message} No server answered within 3 s. {SSH_UNREACHABLE}")
        );
        let plain = Attempt { timeout: Duration::from_secs(3), ..Attempt::default() };
        assert!(!explain(Failure::Selection(message), &plain).to_string().contains(SSH_UNREACHABLE));
    }

    #[test]
    fn hello_tells_the_topology() {
        let build = bson::doc! { "version": "8.0.4" };
        let replica = server_info(&bson::doc! { "setName": "rs0", "maxWireVersion": 25 }, &build);
        assert_eq!(replica, ServerInfo { version: "8.0.4".into(), wire_max: 25, topology: Topology::ReplicaSet { name: "rs0".into() } });
        assert_eq!(server_info(&bson::doc! { "msg": "isdbgrid", "maxWireVersion": 25_i64 }, &build).topology, Topology::Sharded);
        assert_eq!(server_info(&bson::doc! { "maxWireVersion": 9 }, &build).topology, Topology::Standalone);
    }

    #[test]
    fn databases_to_show_when_listing_is_denied() {
        let mut config = password_login("app");
        config.database = Some("shop".into());
        assert_eq!(fallback_databases(&config), ["shop", "admin"]);
        config.mongo.as_mut().unwrap().auth_database = Some("shop".into());
        assert_eq!(fallback_databases(&config), ["shop"]);
        let x509 = mongo("db.example.com", MongoSettings { auth: MongoAuth::X509, ..Default::default() });
        assert!(fallback_databases(&x509).is_empty());
    }
}
