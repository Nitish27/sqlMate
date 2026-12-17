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
use russh::keys::{Algorithm, EcdsaCurve, HashAlg, PrivateKeyWithHashAlg};
use russh::keys::PublicKeyOrCertificate;
use russh::{kex, mac};
use std::borrow::Cow;
use std::path::PathBuf;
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

struct Server {
    expected: Option<String>,
    observed: Arc<std::sync::Mutex<Option<String>>>,
}

impl client::Handler for Server {
    type Error = anyhow::Error;

    async fn check_server_key(&mut self, key: &PublicKeyOrCertificate) -> Result<bool> {
        let PublicKeyOrCertificate::PublicKey { key, .. } = key else {
            return Ok(false);
        };
        let observed = key.fingerprint(HashAlg::Sha256).to_string();
        *self.observed.lock().unwrap() = Some(observed.clone());
        match &self.expected {
            Some(expected) => verify_host_key(Some(expected), &observed).map(|()| true),
            // Only the fingerprint was asked for. Stop before anything else is exchanged.
            None => Ok(false),
        }
    }
}

pub fn require_fingerprint(expected: Option<&str>) -> Result<&str> {
    expected.filter(|fingerprint| !fingerprint.is_empty()).ok_or_else(|| {
        anyhow!("SSH host is not verified. Edit the connection and verify the SSH host fingerprint before connecting.")
    })
}

fn verify_host_key(expected: Option<&str>, observed: &str) -> Result<()> {
    if require_fingerprint(expected)? != observed {
        bail!("SSH host key changed. No credentials were sent. Verify the new fingerprint with your server administrator before updating this connection.");
    }
    Ok(())
}

fn client_config() -> client::Config {
    let mut preferred = russh::Preferred::default();
    // A server has several host keys and shows the one the client prefers. Fingerprints saved by
    // earlier versions follow this order (from libssh2), so changing it would report every saved
    // server as changed.
    preferred.key = Cow::Borrowed(&[
        Algorithm::Ecdsa { curve: EcdsaCurve::NistP256 },
        Algorithm::Ecdsa { curve: EcdsaCurve::NistP384 },
        Algorithm::Ecdsa { curve: EcdsaCurve::NistP521 },
        Algorithm::Ed25519,
        Algorithm::Rsa { hash: Some(HashAlg::Sha512) },
        Algorithm::Rsa { hash: Some(HashAlg::Sha256) },
        Algorithm::Rsa { hash: None },
    ]);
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
) -> (Result<Handle<Server>>, Option<String>) {
    let observed = Arc::default();
    let server = Server { expected: expected.map(str::to_string), observed: Arc::clone(&observed) };
    let connecting = async {
        if host.trim().is_empty() || port == 0 {
            bail!("Enter an SSH host and a valid port");
        }
        let connected = client::connect(Arc::new(client_config()), (host.trim(), port), server);
        tokio::time::timeout(CONNECT_TIMEOUT, connected)
            .await
            .map_err(|_| anyhow!("SSH connection timed out"))?
    };
    let session = connecting.await;
    let observed: Option<String> = observed.lock().unwrap().take();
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

pub async fn inspect_host_key(host: &str, port: u16) -> Result<String> {
    let (session, observed) = open_session(host, port, None).await;
    match (observed, session) {
        (Some(fingerprint), _) => Ok(fingerprint),
        (None, Err(error)) => Err(error),
        (None, Ok(_)) => Err(anyhow!("SSH server did not provide a host key")),
    }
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
    let secret = config.ssh_password.as_deref();
    // Sign in only on the session whose host key was just verified.
    let mut session = open_session(host, config.ssh_port.unwrap_or(22), Some(expected)).await.0?;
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

struct Forwarder {
    config: ConnectionConfig,
    session: Mutex<Arc<Handle<Server>>>,
}

impl Forwarder {
    /// The session, or a new one when the old one ended, for example while the computer slept.
    async fn session(&self) -> Result<Arc<Handle<Server>>> {
        let mut session = self.session.lock().await;
        if session.is_closed() {
            *session = Arc::new(sign_in(&self.config).await?);
        }
        Ok(session.clone())
    }

    async fn forward(&self, mut local: TcpStream) -> Result<()> {
        let host = self.config.host.as_deref().unwrap_or("127.0.0.1");
        let port = self.config.port.unwrap_or(match self.config.db_type {
            DatabaseType::MySql => 3306,
            DatabaseType::Redis => 6379,
            _ => 5432,
        });
        local.set_nodelay(true)?;
        let session = self.session().await?;
        let channel = session.channel_open_direct_tcpip(host, port.into(), "127.0.0.1", 0).await?;
        let mut remote = channel.into_stream();
        tokio::io::copy_bidirectional_with_sizes(&mut local, &mut remote, 64 * 1024, 64 * 1024).await?;
        Ok(())
    }
}

/// Signs in to the SSH server and starts to forward a free local port.
pub async fn open(config: &ConnectionConfig) -> Result<SshTunnel> {
    let session = Mutex::new(Arc::new(sign_in(config).await?));
    let forwarder = Arc::new(Forwarder { config: config.clone(), session });
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let local_port = listener.local_addr()?.port();
    let stop = CancellationToken::new();
    let stopped = stop.clone();
    tokio::spawn(async move {
        loop {
            let local = tokio::select! {
                _ = stopped.cancelled() => return,
                accepted = listener.accept() => accepted,
            };
            let Ok((local, _)) = local else {
                // For example, too many open files. Waiting keeps this from using a full core.
                tokio::time::sleep(Duration::from_millis(100)).await;
                continue;
            };
            let (forwarder, stopped) = (forwarder.clone(), stopped.clone());
            tokio::spawn(async move {
                tokio::select! {
                    _ = stopped.cancelled() => {}
                    result = forwarder.forward(local) => {
                        if let Err(error) = result {
                            eprintln!("SSH tunnel connection ended: {error}");
                        }
                    }
                }
            });
        }
    });
    Ok(SshTunnel { local_port, _stop: stop.drop_guard() })
}

#[cfg(test)]
mod tests {
    use super::*;

    const TRUSTED: &str = "SHA256:AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";
    const CHANGED: &str = "SHA256:BBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBA";

    #[test]
    fn unverified_and_changed_hosts_are_rejected() {
        let unverified = verify_host_key(None, TRUSTED).unwrap_err();
        assert!(unverified.to_string().contains("not verified"));
        assert!(verify_host_key(Some(TRUSTED), TRUSTED).is_ok());
        let changed = verify_host_key(Some(TRUSTED), CHANGED).unwrap_err();
        assert!(changed.to_string().contains("changed"));
    }

    #[test]
    fn key_paths_may_be_short() {
        let home = dirs::home_dir().unwrap();
        assert_eq!(key_path("id_ed25519"), home.join(".ssh/id_ed25519"));
        assert_eq!(key_path("~/keys/work"), home.join("keys/work"));
        assert_eq!(key_path("/etc/key"), PathBuf::from("/etc/key"));
    }
}
