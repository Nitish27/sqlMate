//! Forwards a local port to the database through an SSH server.
//!
//! All database connections share one SSH session, so the user signs in once. `russh` handles
//! every channel of a session in a single loop, which waits when a channel's reader is slow.
//! Whoever uses a tunnelled connection must therefore keep reading from it until it is idle.
use crate::core::{ConnectionConfig, DatabaseType};
use anyhow::{anyhow, bail, Result};
use russh::client::{self, AuthResult, Handle};
use russh::keys::agent::client::{AgentClient, AgentStream};
use russh::keys::agent::AgentIdentity;
use russh::keys::known_hosts::known_host_keys_path;
use russh::keys::{Algorithm, EcdsaCurve, HashAlg, PrivateKeyWithHashAlg, PublicKey};
use russh::keys::PublicKeyOrCertificate;
use russh::{kex, mac, ChannelStream};
use serde::Serialize;
use std::borrow::Cow;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Mutex;
use tokio_util::sync::{CancellationToken, DropGuard};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// Two minutes leaves time to approve a key in the agent, or to touch a security key.
const SIGN_IN_TIMEOUT: Duration = Duration::from_secs(120);
/// OpenSSH servers close the connection after six failed attempts.
const MAX_AGENT_KEYS: usize = 5;

pub struct SshTunnel {
    pub local_port: u16,
    /// Dropping the tunnel stops its listener and closes its connections.
    _stop: DropGuard,
}

/// The host key types SqlMate checks, in OpenSSH's order of preference.
const KEY_TYPES: [Algorithm; 5] = [
    Algorithm::Ed25519,
    Algorithm::Ecdsa { curve: EcdsaCurve::NistP256 },
    Algorithm::Ecdsa { curve: EcdsaCurve::NistP384 },
    Algorithm::Ecdsa { curve: EcdsaCurve::NistP521 },
    Algorithm::Rsa { hash: None },
];

/// Versions before 0.23.0 saved only the fingerprint of the key libssh2 prefers: ECDSA, then
/// Ed25519, then RSA. Asking in that order shows those connections the key they saved.
const LEGACY_KEY_TYPES: [Algorithm; 5] = [
    Algorithm::Ecdsa { curve: EcdsaCurve::NistP256 },
    Algorithm::Ecdsa { curve: EcdsaCurve::NistP384 },
    Algorithm::Ecdsa { curve: EcdsaCurve::NistP521 },
    Algorithm::Ed25519,
    Algorithm::Rsa { hash: None },
];

/// A key's type, whichever signature it was used with.
fn key_type(algorithm: Algorithm) -> Algorithm {
    match algorithm {
        Algorithm::Rsa { .. } => Algorithm::Rsa { hash: None },
        other => other,
    }
}

/// The algorithms to offer the server for these key types, in order.
fn key_algorithms(key_types: &[Algorithm]) -> Vec<Algorithm> {
    key_types
        .iter()
        .flat_map(|key_type| match key_type {
            // An RSA key signs with any of these; the strongest first.
            Algorithm::Rsa { .. } => vec![
                Algorithm::Rsa { hash: Some(HashAlg::Sha512) },
                Algorithm::Rsa { hash: Some(HashAlg::Sha256) },
                Algorithm::Rsa { hash: None },
            ],
            other => vec![other.clone()],
        })
        .collect()
}

/// OpenSSH's order with the types `known_hosts` records for the host first, as `ssh` asks.
fn known_first(known: &[PublicKey]) -> Vec<Algorithm> {
    let recorded = |wanted: &Algorithm| known.iter().any(|key| key_type(key.algorithm()) == *wanted);
    let (first, rest): (Vec<_>, Vec<_>) = KEY_TYPES.into_iter().partition(recorded);
    first.into_iter().chain(rest).collect()
}

/// The host key saved with a connection.
#[derive(Debug, PartialEq)]
enum SavedKey<'a> {
    /// `<key type> SHA256:<hash>`, such as `ssh-ed25519 SHA256:...`.
    Pinned { key_type: Algorithm, fingerprint: &'a str },
    /// `SHA256:<hash>` alone, as versions before 0.23.0 saved it.
    Legacy(&'a str),
}

impl<'a> SavedKey<'a> {
    fn parse(saved: &'a str) -> Result<Self> {
        let saved = saved.trim();
        let Some((name, fingerprint)) = saved.split_once(' ') else {
            return Ok(Self::Legacy(saved));
        };
        let key_type = Algorithm::new(name)
            .ok()
            .filter(|key_type| KEY_TYPES.contains(key_type))
            .ok_or_else(|| anyhow!("SqlMate cannot check a {name} host key. Check the SSH server's key again."))?;
        Ok(Self::Pinned { key_type, fingerprint: fingerprint.trim() })
    }

    /// The key types to ask the server for, so that it shows this key.
    fn key_types(&self) -> Vec<Algorithm> {
        match self {
            Self::Pinned { key_type, .. } => vec![key_type.clone()],
            Self::Legacy(_) => LEGACY_KEY_TYPES.to_vec(),
        }
    }

    fn matches(&self, key: &PublicKey) -> bool {
        let fingerprint = key.fingerprint(HashAlg::Sha256).to_string();
        match self {
            Self::Pinned { key_type: saved_type, fingerprint: saved } => {
                *saved_type == key_type(key.algorithm()) && *saved == fingerprint
            }
            Self::Legacy(saved) => *saved == fingerprint,
        }
    }
}

/// A key as it is saved with a connection: its type and SHA256 fingerprint.
pub fn saved_form(key: &PublicKey) -> String {
    format!("{} {}", key_type(key.algorithm()).as_str(), key.fingerprint(HashAlg::Sha256))
}

/// Whether the key a server shows can be trusted without asking.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum HostTrust {
    /// It is the key saved with the connection.
    Saved,
    /// The connection saved another key.
    SavedChanged,
    /// `known_hosts` records this key for the host.
    KnownHosts,
    /// `known_hosts` records other keys for the host, and not this one.
    KnownHostsChanged,
    /// Nothing records a key for the host.
    Unknown,
}

#[derive(Debug, Clone, Serialize)]
pub struct HostKeyCheck {
    /// The key the server showed, as `saved_form` writes it.
    pub key: String,
    pub trust: HostTrust,
}

/// The `known_hosts` file OpenSSH uses for this user.
pub fn default_known_hosts() -> PathBuf {
    dirs::home_dir().map(|home| home.join(".ssh").join("known_hosts")).unwrap_or_default()
}

/// The keys `known_hosts` records for this host and port. A file that cannot be read records none.
fn known_host_keys(host: &str, port: u16, known_hosts: &Path) -> Vec<PublicKey> {
    known_host_keys_path(host.trim(), port, known_hosts)
        .map(|keys| keys.into_iter().map(|(_, key)| key).collect())
        .unwrap_or_default()
}

fn known_hosts_trust(known: &[PublicKey], key: &PublicKey) -> HostTrust {
    if known.is_empty() {
        HostTrust::Unknown
    } else if known.iter().any(|recorded| recorded.key_data() == key.key_data()) {
        HostTrust::KnownHosts
    } else {
        HostTrust::KnownHostsChanged
    }
}

struct Server {
    expected: Option<String>,
    observed: Arc<std::sync::Mutex<Option<PublicKey>>>,
}

impl client::Handler for Server {
    type Error = anyhow::Error;

    async fn check_server_key(&mut self, key: &PublicKeyOrCertificate) -> Result<bool> {
        let PublicKeyOrCertificate::PublicKey { key, .. } = key else {
            return Ok(false);
        };
        *self.observed.lock().unwrap() = Some(key.clone());
        match &self.expected {
            Some(expected) => verify_host_key(Some(expected), key).map(|()| true),
            // Only the key was asked for. Stop before anything else is exchanged.
            None => Ok(false),
        }
    }
}

pub fn require_fingerprint(expected: Option<&str>) -> Result<&str> {
    expected.filter(|fingerprint| !fingerprint.is_empty()).ok_or_else(|| {
        anyhow!("SSH host is not verified. Edit the connection and verify the SSH host fingerprint before connecting.")
    })
}

fn verify_host_key(expected: Option<&str>, observed: &PublicKey) -> Result<()> {
    if !SavedKey::parse(require_fingerprint(expected)?)?.matches(observed) {
        bail!("SSH host key changed. No credentials were sent. Verify the new fingerprint with your server administrator before updating this connection.");
    }
    Ok(())
}

fn client_config(key_types: &[Algorithm]) -> client::Config {
    let mut preferred = russh::Preferred {
        // A server has several host keys and shows the first of these it has.
        key: Cow::Owned(key_algorithms(key_types)),
        ..Default::default()
    };
    // Old servers that earlier versions could reach. A modern server never selects these.
    preferred.kex.to_mut().push(kex::DH_G14_SHA1);
    preferred.mac.to_mut().extend([mac::HMAC_SHA1_ETM, mac::HMAC_SHA1]);
    client::Config {
        preferred,
        nodelay: true,
        channel_buffer_size: 1024,
        // Keeps firewalls from dropping an idle tunnel, and notices a dead one within a minute.
        keepalive_interval: Some(Duration::from_secs(15)),
        keepalive_max: 3,
        ..Default::default()
    }
}

async fn open_session(
    host: &str,
    port: u16,
    expected: Option<&str>,
    key_types: &[Algorithm],
) -> (Result<Handle<Server>>, Option<PublicKey>) {
    let observed = Arc::default();
    let server = Server { expected: expected.map(str::to_string), observed: Arc::clone(&observed) };
    let connecting = async {
        if host.trim().is_empty() || port == 0 {
            bail!("Enter an SSH host and a valid port");
        }
        let connected = client::connect(Arc::new(client_config(key_types)), (host.trim(), port), server);
        tokio::time::timeout(CONNECT_TIMEOUT, connected)
            .await
            .map_err(|_| anyhow!("SSH connection timed out"))?
    };
    let session = connecting.await;
    let observed: Option<PublicKey> = observed.lock().unwrap().take();
    // The library reports a refused host key only as "disconnected".
    let refused = match (expected, &observed) {
        (Some(expected), Some(observed)) => verify_host_key(Some(expected), observed).err(),
        _ => None,
    };
    let session = session.map_err(|error| match error.downcast_ref::<russh::Error>() {
        Some(russh::Error::Disconnect | russh::Error::HUP) => anyhow!("The SSH server closed the connection before sign-in. Many servers do this for a short time after failed attempts. Wait a minute, then try again."),
        _ => error,
    });
    (refused.map_or(session, Err), observed)
}

/// The key the server shows when asked for these types. Nothing is sent but the handshake.
async fn observe(host: &str, port: u16, key_types: &[Algorithm]) -> Result<PublicKey> {
    let (session, observed) = open_session(host, port, None, key_types).await;
    match (observed, session) {
        (Some(key), _) => Ok(key),
        (None, Err(error)) => Err(error),
        (None, Ok(_)) => Err(anyhow!("SSH server did not provide a host key")),
    }
}

/// Asks the server for its key, the saved one if there is one, and says whether it is trusted.
pub async fn inspect_host_key(
    host: &str,
    port: u16,
    saved: Option<&str>,
    known_hosts: &Path,
) -> Result<HostKeyCheck> {
    let saved = saved.map(str::trim).filter(|saved| !saved.is_empty()).map(SavedKey::parse).transpose()?;
    let known = known_host_keys(host, port, known_hosts);
    let key_types = match &saved {
        Some(saved) => {
            // A server without the saved type shows another key, which is reported as changed.
            let mut key_types = saved.key_types();
            let rest: Vec<_> = KEY_TYPES.into_iter().filter(|other| !key_types.contains(other)).collect();
            key_types.extend(rest);
            key_types
        }
        None => known_first(&known),
    };
    let key = observe(host, port, &key_types).await?;
    let trust = match &saved {
        Some(saved) if saved.matches(&key) => HostTrust::Saved,
        Some(_) => HostTrust::SavedChanged,
        None => known_hosts_trust(&known, &key),
    };
    Ok(HostKeyCheck { key: saved_form(&key), trust })
}

/// The server's key with this fingerprint, of any type, as `saved_form` writes it. Asks for each
/// type in turn and never signs in.
pub async fn find_host_key(host: &str, port: u16, fingerprint: &str) -> Result<Option<String>> {
    let fingerprint = fingerprint.trim();
    let matches = |key: &PublicKey| key.fingerprint(HashAlg::Sha256).to_string() == fingerprint;
    // The first answer also shows whether the server can be reached at all.
    let first = observe(host, port, &KEY_TYPES).await?;
    if matches(&first) {
        return Ok(Some(saved_form(&first)));
    }
    let shown = key_type(first.algorithm());
    for wanted in KEY_TYPES.into_iter().filter(|wanted| *wanted != shown) {
        // A server without a key of this type ends the handshake.
        match observe(host, port, std::slice::from_ref(&wanted)).await {
            Ok(key) if matches(&key) => return Ok(Some(saved_form(&key))),
            _ => {}
        }
    }
    Ok(None)
}

/// Accepts a full path, `~/path`, or just the name of a file in `~/.ssh`.
fn key_path(path: &str) -> PathBuf {
    let home = dirs::home_dir().unwrap_or_default();
    if let Some(rest) = path.strip_prefix("~/") {
        home.join(rest)
    } else if path.contains(['/', '\\']) {
        path.into()
    } else {
        home.join(".ssh").join(path)
    }
}

async fn rsa_hash(session: &Handle<Server>, algorithm: &Algorithm) -> Result<Option<HashAlg>> {
    if !matches!(algorithm, Algorithm::Rsa { .. }) {
        return Ok(None);
    }
    // A server that does not say which hashes it accepts is at least able to use SHA-256.
    Ok(session.best_supported_rsa_hash().await?.unwrap_or(Some(HashAlg::Sha256)))
}

async fn sign_in_with_key(
    session: &mut Handle<Server>,
    user: &str,
    path: &str,
    passphrase: Option<&str>,
) -> Result<bool> {
    let path = key_path(path);
    if !path.exists() {
        bail!("SSH key file not found at: {}", path.display());
    }
    let passphrase = passphrase.filter(|passphrase| !passphrase.is_empty());
    let key = match russh::keys::load_secret_key(&path, passphrase) {
        Ok(key) => key,
        Err(russh::keys::Error::KeyIsEncrypted) if passphrase.is_none() => {
            bail!("SSH_KEY_PASSPHRASE_REQUIRED: This SSH key is protected. Enter its passphrase.");
        }
        Err(_) if passphrase.is_some() => {
            bail!("SSH_KEY_PASSPHRASE_REQUIRED: The SSH key could not be unlocked. Check the passphrase.");
        }
        Err(error) => bail!("The SSH key could not be read: {error}"),
    };
    let hash = rsa_hash(session, &key.algorithm()).await?;
    let key = PrivateKeyWithHashAlg::new(Arc::new(key), hash);
    Ok(session.authenticate_publickey(user, key).await?.success())
}

type Agent = AgentClient<Box<dyn AgentStream + Send + Unpin>>;

async fn connect_agent() -> Result<Agent> {
    #[cfg(unix)]
    let agent = AgentClient::connect_env().await.map(AgentClient::dynamic);
    #[cfg(windows)]
    let agent = AgentClient::connect_named_pipe(r"\\.\pipe\openssh-ssh-agent")
        .await
        .map(AgentClient::dynamic);
    agent.map_err(|_| anyhow!("No SSH agent is running. Start one and add your key with ssh-add, or choose a key file."))
}

async fn sign_in_with_agent(session: &mut Handle<Server>, user: &str) -> Result<bool> {
    let mut agent = connect_agent().await?;
    let keys: Vec<_> = agent
        .request_identities()
        .await?
        .into_iter()
        .filter_map(|identity| match identity {
            AgentIdentity::PublicKey { key, .. } => Some(key),
            _ => None,
        })
        .collect();
    if keys.is_empty() {
        bail!("The SSH agent has no keys. Add one with ssh-add, or choose a key file.");
    }
    for key in keys.into_iter().take(MAX_AGENT_KEYS) {
        let hash = rsa_hash(session, &key.algorithm()).await?;
        match session.authenticate_publickey_with(user, key, hash, &mut agent).await {
            Ok(AuthResult::Success) => return Ok(true),
            Ok(AuthResult::Failure { .. }) => {}
            // The user declined this key, or the agent cannot use it. Another may work.
            Err(_) if !session.is_closed() => {}
            Err(error) => bail!("SSH agent sign-in failed: {error}"),
        }
    }
    Ok(false)
}

async fn sign_in(config: &ConnectionConfig) -> Result<Handle<Server>> {
    let host = config.ssh_host.as_deref().ok_or_else(|| anyhow!("SSH host missing"))?;
    let user = config.ssh_username.as_deref().ok_or_else(|| anyhow!("SSH username missing"))?;
    let expected = require_fingerprint(config.ssh_host_fingerprint.as_deref())?;
    let key_types = SavedKey::parse(expected)?.key_types();
    let secret = config.ssh_password.as_deref();
    // Sign in only on the session whose host key was just verified.
    let mut session = open_session(host, config.ssh_port.unwrap_or(22), Some(expected), &key_types).await.0?;
    let signing_in = async {
        match config.ssh_auth_method.as_deref() {
            Some("password") => {
                let password = secret.ok_or_else(|| anyhow!("SSH password missing"))?;
                Ok(session.authenticate_password(user, password).await?.success())
            }
            Some("agent") => sign_in_with_agent(&mut session, user).await,
            _ => {
                let path = config.ssh_private_key_path.as_deref();
                let path = path.ok_or_else(|| anyhow!("Unsupported or missing SSH auth method"))?;
                sign_in_with_key(&mut session, user, path, secret).await
            }
        }
    };
    let accepted = tokio::time::timeout(SIGN_IN_TIMEOUT, signing_in)
        .await
        .map_err(|_| anyhow!("SSH sign-in timed out"))??;
    if !accepted {
        bail!("SSH authentication failed. Check the user name and the password or key.");
    }
    Ok(session)
}

/// One signed-in SSH session, shared by every connection of a saved connection so the user signs
/// in once, and signed in again when it ends, for example while the computer slept.
pub struct SshSession {
    config: ConnectionConfig,
    handle: Mutex<Arc<Handle<Server>>>,
}

impl SshSession {
    /// Checks the saved host key and signs in.
    pub async fn open(config: &ConnectionConfig) -> Result<Arc<SshSession>> {
        let handle = Mutex::new(Arc::new(sign_in(config).await?));
        Ok(Arc::new(SshSession { config: config.clone(), handle }))
    }

    async fn handle(&self) -> Result<Arc<Handle<Server>>> {
        let mut handle = self.handle.lock().await;
        if handle.is_closed() {
            *handle = Arc::new(sign_in(&self.config).await?);
        }
        Ok(handle.clone())
    }

    /// A connection to `host:port` made by the SSH server, which also resolves the name. A refusal
    /// is a `russh::Error::ChannelOpenFailure`.
    pub async fn channel(&self, host: &str, port: u16) -> Result<ChannelStream<client::Msg>> {
        let handle = self.handle().await?;
        let channel = handle.channel_open_direct_tcpip(host, port.into(), "127.0.0.1", 0).await?;
        Ok(channel.into_stream())
    }
}

/// Accepts connections on `listener` until `stop` is cancelled, each handled in its own task,
/// which `stop` also ends.
pub(crate) fn serve<F, Fut>(listener: TcpListener, stop: CancellationToken, what: &'static str, handle: F)
where
    F: Fn(TcpStream) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = Result<()>> + Send + 'static,
{
    tokio::spawn(async move {
        loop {
            let local = tokio::select! {
                _ = stop.cancelled() => return,
                accepted = listener.accept() => accepted,
            };
            let Ok((local, _)) = local else {
                // For example, too many open files. Waiting keeps this from using a full core.
                tokio::time::sleep(Duration::from_millis(100)).await;
                continue;
            };
            let (connection, stopped) = (handle(local), stop.clone());
            tokio::spawn(async move {
                tokio::select! {
                    _ = stopped.cancelled() => {}
                    result = connection => {
                        if let Err(error) = result {
                            eprintln!("{what} connection ended: {error}");
                        }
                    }
                }
            });
        }
    });
}

/// The saved connection's database, where a tunnel's connections go.
fn target(config: &ConnectionConfig) -> (&str, u16) {
    let host = config.host.as_deref().unwrap_or("127.0.0.1");
    let port = config.port.unwrap_or(match config.db_type {
        DatabaseType::MySql => 3306,
        DatabaseType::Redis => 6379,
        DatabaseType::MongoDb => crate::core::mongo_adapter::DEFAULT_PORT,
        _ => 5432,
    });
    (host, port)
}

async fn forward(session: &SshSession, mut local: TcpStream) -> Result<()> {
    let (host, port) = target(&session.config);
    local.set_nodelay(true)?;
    let mut remote = session.channel(host, port).await?;
    tokio::io::copy_bidirectional_with_sizes(&mut local, &mut remote, 64 * 1024, 64 * 1024).await?;
    Ok(())
}

/// Signs in to the SSH server and starts to forward a free local port.
pub async fn open(config: &ConnectionConfig) -> Result<SshTunnel> {
    let session = SshSession::open(config).await?;
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let local_port = listener.local_addr()?.port();
    let stop = CancellationToken::new();
    serve(listener, stop.clone(), "SSH tunnel", move |local| {
        let session = session.clone();
        async move { forward(&session, local).await }
    });
    Ok(SshTunnel { local_port, _stop: stop.drop_guard() })
}

#[cfg(test)]
mod tests {
    use super::*;

    // Made with ssh-keygen for these tests only.
    const ED25519_A: &str = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIDyZ+pKPJrsrTTe1uhtKXEIXcCQF61gOPtI8t9R/Yt/v";
    const ED25519_A_SHA256: &str = "SHA256:t7u1II7MDrmfuNBB+zh5cd6Mb92gW9pZ6s4PC9F6Fws";
    const ED25519_B: &str = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAION6ggdXvuZXWG6+4ztq4y8myP2fqj52jJorcMOW3IoK";
    const ECDSA_C: &str = "ecdsa-sha2-nistp256 AAAAE2VjZHNhLXNoYTItbmlzdHAyNTYAAAAIbmlzdHAyNTYAAABBBMTzrHtd9PFxiBj7lupB6Ln017zjAnxSqWfE1uGc4lr2pmGKiKxLgA0c4Vg3+LotBzHG3jLyI+5iYPd16KKgc7s=";
    const ECDSA_C_SHA256: &str = "SHA256:/b4N+UUWCACPwB0wM7j8+33t1d6A8oUL56YS2e8cic0";
    /// `db.example.com` and ED25519_A, hashed by `ssh-keygen -H` as OpenSSH writes it by default.
    const HASHED_A: &str = "|1|4gqyvwwHNjRoV3erpUcftsuzO5g=|J1U/wOmIPW1TqIxnyIuWdkOGaJg=";

    fn key(line: &str) -> PublicKey {
        PublicKey::from_openssh(line).unwrap()
    }

    fn names(key_types: &[Algorithm]) -> Vec<String> {
        key_algorithms(key_types).iter().map(|algorithm| algorithm.as_str().to_string()).collect()
    }

    #[test]
    fn saved_keys_name_their_type_and_old_ones_do_not() {
        assert_eq!(saved_form(&key(ED25519_A)), format!("ssh-ed25519 {ED25519_A_SHA256}"));
        assert_eq!(saved_form(&key(ECDSA_C)), format!("ecdsa-sha2-nistp256 {ECDSA_C_SHA256}"));
        assert_eq!(
            SavedKey::parse(&format!(" ssh-ed25519 {ED25519_A_SHA256} ")).unwrap(),
            SavedKey::Pinned { key_type: Algorithm::Ed25519, fingerprint: ED25519_A_SHA256 }
        );
        assert_eq!(SavedKey::parse(ED25519_A_SHA256).unwrap(), SavedKey::Legacy(ED25519_A_SHA256));
        // A signature name is not a key type, and DSA host keys are not checked.
        for unsupported in ["rsa-sha2-512 SHA256:x", "ssh-dss SHA256:x", "nonsense SHA256:x"] {
            assert!(SavedKey::parse(unsupported).is_err(), "{unsupported}");
        }
    }

    #[test]
    fn a_saved_key_matches_only_its_own_type_and_fingerprint() {
        let pinned = format!("ssh-ed25519 {ED25519_A_SHA256}");
        assert!(verify_host_key(Some(&pinned), &key(ED25519_A)).is_ok());
        let changed = verify_host_key(Some(&pinned), &key(ED25519_B)).unwrap_err();
        assert!(changed.to_string().contains("changed"));
        // The same hash under another type is another key.
        let other_type = format!("ecdsa-sha2-nistp256 {ED25519_A_SHA256}");
        assert!(verify_host_key(Some(&other_type), &key(ED25519_A)).is_err());
        // Saved by an earlier version: the fingerprint alone.
        assert!(verify_host_key(Some(ED25519_A_SHA256), &key(ED25519_A)).is_ok());
        assert!(verify_host_key(Some(ED25519_A_SHA256), &key(ED25519_B)).is_err());
        let unverified = verify_host_key(None, &key(ED25519_A)).unwrap_err();
        assert!(unverified.to_string().contains("not verified"));
    }

    #[test]
    fn the_server_is_asked_for_the_saved_type_or_the_recorded_types_first() {
        let rsa = SavedKey::Pinned { key_type: Algorithm::Rsa { hash: None }, fingerprint: "x" };
        assert_eq!(names(&rsa.key_types()), ["rsa-sha2-512", "rsa-sha2-256", "ssh-rsa"]);
        assert_eq!(
            names(&SavedKey::Legacy("x").key_types()),
            ["ecdsa-sha2-nistp256", "ecdsa-sha2-nistp384", "ecdsa-sha2-nistp521", "ssh-ed25519",
                "rsa-sha2-512", "rsa-sha2-256", "ssh-rsa"]
        );
        assert_eq!(
            names(&known_first(&[])),
            ["ssh-ed25519", "ecdsa-sha2-nistp256", "ecdsa-sha2-nistp384", "ecdsa-sha2-nistp521",
                "rsa-sha2-512", "rsa-sha2-256", "ssh-rsa"]
        );
        assert_eq!(
            names(&known_first(&[key(ECDSA_C)])),
            ["ecdsa-sha2-nistp256", "ssh-ed25519", "ecdsa-sha2-nistp384", "ecdsa-sha2-nistp521",
                "rsa-sha2-512", "rsa-sha2-256", "ssh-rsa"]
        );
    }

    #[test]
    fn known_hosts_trusts_only_a_recorded_key() {
        assert_eq!(known_hosts_trust(&[], &key(ED25519_A)), HostTrust::Unknown);
        assert_eq!(known_hosts_trust(&[key(ECDSA_C), key(ED25519_A)], &key(ED25519_A)), HostTrust::KnownHosts);
        assert_eq!(known_hosts_trust(&[key(ED25519_B)], &key(ED25519_A)), HostTrust::KnownHostsChanged);
        // The host is known, but not by the key it shows now.
        assert_eq!(known_hosts_trust(&[key(ECDSA_C)], &key(ED25519_A)), HostTrust::KnownHostsChanged);
    }

    #[test]
    fn known_hosts_lines_are_found_by_host_and_port_even_when_hashed() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("known_hosts");
        std::fs::write(&path, format!(
            "# comment\n{HASHED_A} {ED25519_A}\n[db.example.com]:2222 {ECDSA_C}\nother.example.com {ED25519_B}\n"
        )).unwrap();
        let found = |host: &str, port: u16, path: &Path| -> Vec<String> {
            known_host_keys(host, port, path).iter().map(saved_form).collect()
        };
        assert_eq!(found("db.example.com", 22, &path), [saved_form(&key(ED25519_A))]);
        assert_eq!(found("db.example.com", 2222, &path), [saved_form(&key(ECDSA_C))]);
        assert!(found("unknown.example.com", 22, &path).is_empty());
        assert!(found("db.example.com", 22, &dir.path().join("missing")).is_empty());
    }

    #[test]
    fn key_paths_may_be_short() {
        let home = dirs::home_dir().unwrap();
        assert_eq!(key_path("id_ed25519"), home.join(".ssh/id_ed25519"));
        assert_eq!(key_path("~/keys/work"), home.join("keys/work"));
        assert_eq!(key_path("/etc/key"), PathBuf::from("/etc/key"));
    }
}
