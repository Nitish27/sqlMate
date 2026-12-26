//! A SOCKS5 server on 127.0.0.1 that makes each connection through the SSH session, so the MongoDB
//! driver can reach every member of a replica set behind an SSH server, by the members' own names.
//!
//! CONNECT only, username and password only (RFC 1929), with credentials made for each bridge. The
//! target name is passed to the SSH server as received: the SSH server resolves it.
use crate::core::ssh_tunnel::{self, SshSession};
use anyhow::{anyhow, bail, Result};
use async_trait::async_trait;
use russh::ChannelStream;
use std::net::{Ipv4Addr, Ipv6Addr};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio_util::sync::{CancellationToken, DropGuard};

/// A client that has not finished asking within this time is dropped.
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);

const VERSION: u8 = 0x05;
const USER_PASSWORD: u8 = 0x02;
const NO_ACCEPTABLE_METHOD: u8 = 0xFF;
const CONNECT: u8 = 0x01;

// Replies (RFC 1928 section 6).
const SUCCEEDED: u8 = 0x00;
const GENERAL_FAILURE: u8 = 0x01;
const NOT_ALLOWED: u8 = 0x02;
const HOST_UNREACHABLE: u8 = 0x04;
const COMMAND_NOT_SUPPORTED: u8 = 0x07;
const ADDRESS_TYPE_NOT_SUPPORTED: u8 = 0x08;

pub struct SocksBridge {
    pub port: u16,
    pub username: String,
    pub password: String,
    /// Dropping the bridge stops its listener and closes its connections.
    _stop: DropGuard,
}

/// Opens the connection a client asked for.
#[async_trait]
pub trait Opener: Send + Sync + 'static {
    type Stream: AsyncRead + AsyncWrite + Unpin + Send + 'static;
    async fn open(&self, host: &str, port: u16) -> Result<Self::Stream>;
}

#[async_trait]
impl Opener for SshSession {
    type Stream = ChannelStream<russh::client::Msg>;
    async fn open(&self, host: &str, port: u16) -> Result<Self::Stream> {
        self.channel(host, port).await
    }
}

struct Credentials {
    username: String,
    password: String,
}

/// 122 random bits from the operating system, as hex.
fn random_hex() -> String {
    uuid::Uuid::new_v4().simple().to_string()
}

/// Starts a bridge on a free port of 127.0.0.1, with a user name and password made for it.
pub async fn open<O: Opener>(opener: Arc<O>) -> Result<SocksBridge> {
    let credentials = Arc::new(Credentials { username: random_hex(), password: format!("{}{}", random_hex(), random_hex()) });
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    let stop = CancellationToken::new();
    let (username, password) = (credentials.username.clone(), credentials.password.clone());
    ssh_tunnel::serve(listener, stop.clone(), "SOCKS bridge", move |client| {
        let (opener, credentials) = (opener.clone(), credentials.clone());
        async move {
            client.set_nodelay(true)?;
            serve_one(opener.as_ref(), &credentials, client).await
        }
    });
    Ok(SocksBridge { port, username, password, _stop: stop.drop_guard() })
}

/// Equal without stopping at the first difference, so timing does not tell how much matched.
fn same(given: &[u8], expected: &[u8]) -> bool {
    given.len() == expected.len() && std::hint::black_box(given.iter().zip(expected).fold(0u8, |acc, (a, b)| acc | (a ^ b))) == 0
}

fn reply(code: u8) -> [u8; 10] {
    [VERSION, code, 0x00, 0x01, 0, 0, 0, 0, 0, 0]
}

/// The reply for a connection the SSH server would not make.
fn refusal(error: &anyhow::Error) -> u8 {
    match error.downcast_ref::<russh::Error>() {
        Some(russh::Error::ChannelOpenFailure(russh::ChannelOpenFailure::AdministrativelyProhibited)) => NOT_ALLOWED,
        Some(russh::Error::ChannelOpenFailure(russh::ChannelOpenFailure::ConnectFailed)) => HOST_UNREACHABLE,
        _ => GENERAL_FAILURE,
    }
}

async fn serve_one<O: Opener, S: AsyncRead + AsyncWrite + Unpin>(opener: &O, credentials: &Credentials, mut client: S) -> Result<()> {
    let (host, port) = tokio::time::timeout(HANDSHAKE_TIMEOUT, handshake(&mut client, credentials))
        .await
        .map_err(|_| anyhow!("the client did not finish the SOCKS5 handshake in time"))??;
    let mut remote = match opener.open(&host, port).await {
        Ok(remote) => remote,
        Err(error) => {
            client.write_all(&reply(refusal(&error))).await?;
            return Err(error.context(format!("could not reach {host}:{port}")));
        }
    };
    client.write_all(&reply(SUCCEEDED)).await?;
    tokio::io::copy_bidirectional_with_sizes(&mut client, &mut remote, 64 * 1024, 64 * 1024).await?;
    Ok(())
}

/// Greeting, sign-in and request. Answers every refusal before returning it as an error.
async fn handshake<S: AsyncRead + AsyncWrite + Unpin>(client: &mut S, credentials: &Credentials) -> Result<(String, u16)> {
    let [version, count] = read::<2, S>(client).await?;
    if version != VERSION {
        bail!("not a SOCKS5 client (version {version})");
    }
    let mut methods = vec![0; count.into()];
    client.read_exact(&mut methods).await?;
    // Never "no authentication", though the driver offers it next to username and password.
    if !methods.contains(&USER_PASSWORD) {
        client.write_all(&[VERSION, NO_ACCEPTABLE_METHOD]).await?;
        bail!("the client did not offer username and password");
    }
    client.write_all(&[VERSION, USER_PASSWORD]).await?;

    let [_, length] = read::<2, S>(client).await?;
    let mut username = vec![0; length.into()];
    client.read_exact(&mut username).await?;
    let [length] = read::<1, S>(client).await?;
    let mut password = vec![0; length.into()];
    client.read_exact(&mut password).await?;
    // Both are compared, whatever the first gives.
    let user_matches = same(&username, credentials.username.as_bytes());
    let password_matches = same(&password, credentials.password.as_bytes());
    if !(user_matches & password_matches) {
        client.write_all(&[0x01, 0x01]).await?;
        bail!("wrong SOCKS5 user name or password");
    }
    client.write_all(&[0x01, 0x00]).await?;

    let [version, command, _, address_type] = read::<4, S>(client).await?;
    if version != VERSION {
        bail!("not a SOCKS5 request (version {version})");
    }
    if command != CONNECT {
        client.write_all(&reply(COMMAND_NOT_SUPPORTED)).await?;
        bail!("SOCKS5 command {command} is not supported");
    }
    let host = match address_type {
        0x01 => Ipv4Addr::from(read::<4, S>(client).await?).to_string(),
        0x04 => Ipv6Addr::from(read::<16, S>(client).await?).to_string(),
        0x03 => {
            let [length] = read::<1, S>(client).await?;
            let mut name = vec![0; length.into()];
            client.read_exact(&mut name).await?;
            match String::from_utf8(name) {
                Ok(name) if !name.is_empty() => name,
                _ => {
                    client.write_all(&reply(ADDRESS_TYPE_NOT_SUPPORTED)).await?;
                    bail!("the SOCKS5 request has an empty or unreadable host name");
                }
            }
        }
        other => {
            client.write_all(&reply(ADDRESS_TYPE_NOT_SUPPORTED)).await?;
            bail!("SOCKS5 address type {other} is not supported");
        }
    };
    let port = u16::from_be_bytes(read::<2, S>(client).await?);
    Ok((host, port))
}

async fn read<const N: usize, S: AsyncRead + Unpin>(client: &mut S) -> Result<[u8; N]> {
    let mut bytes = [0; N];
    client.read_exact(&mut bytes).await?;
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;
    use tokio::io::DuplexStream;

    /// Records what it was asked to open; with `fail`, refuses as an SSH server would.
    #[derive(Default)]
    struct Fake {
        asked: Mutex<Vec<(String, u16)>>,
        fail: Option<russh::ChannelOpenFailure>,
    }

    #[async_trait]
    impl Opener for Fake {
        type Stream = DuplexStream;
        async fn open(&self, host: &str, port: u16) -> Result<DuplexStream> {
            self.asked.lock().unwrap().push((host.to_string(), port));
            if let Some(failure) = self.fail.clone() {
                return Err(russh::Error::ChannelOpenFailure(failure).into());
            }
            let (ours, theirs) = tokio::io::duplex(1024);
            // An echo server stands in for the database.
            tokio::spawn(async move {
                let (mut read, mut write) = tokio::io::split(theirs);
                let _ = tokio::io::copy(&mut read, &mut write).await;
            });
            Ok(ours)
        }
    }

    fn credentials() -> Credentials {
        Credentials { username: "user".into(), password: "secret".into() }
    }

    fn sign_in(user: &str, password: &str) -> Vec<u8> {
        let mut bytes = vec![0x01, user.len() as u8];
        bytes.extend(user.as_bytes());
        bytes.push(password.len() as u8);
        bytes.extend(password.as_bytes());
        bytes
    }

    /// Sends `sent` as the client, closes its side, and returns everything the bridge answered and
    /// the bridge's result.
    async fn exchange(opener: &Fake, sent: Vec<u8>) -> (Vec<u8>, Result<()>) {
        let (mut client, server) = tokio::io::duplex(4096);
        let credentials = credentials();
        let bridge = serve_one(opener, &credentials, server);
        let talk = async move {
            client.write_all(&sent).await.unwrap();
            client.shutdown().await.unwrap();
            let mut answer = Vec::new();
            let _ = client.read_to_end(&mut answer).await;
            answer
        };
        let (result, answer) = tokio::join!(bridge, talk);
        (answer, result)
    }

    fn request(command: u8, address: &[u8], port: u16) -> Vec<u8> {
        let mut bytes = vec![VERSION, command, 0x00];
        bytes.extend(address);
        bytes.extend(port.to_be_bytes());
        bytes
    }

    fn domain(name: &str) -> Vec<u8> {
        let mut bytes = vec![0x03, name.len() as u8];
        bytes.extend(name.as_bytes());
        bytes
    }

    fn session(methods: &[u8], user: &str, password: &str, request: Vec<u8>) -> Vec<u8> {
        let mut bytes = vec![VERSION, methods.len() as u8];
        bytes.extend(methods);
        bytes.extend(sign_in(user, password));
        bytes.extend(request);
        bytes
    }

    #[tokio::test]
    async fn a_signed_in_connect_reaches_the_target_by_the_name_sent() {
        let opener = Fake::default();
        let mut sent = session(&[0x00, USER_PASSWORD], "user", "secret", request(CONNECT, &domain("mongo-rs2"), 27017));
        sent.extend(b"ping");
        let (answer, result) = exchange(&opener, sent).await;
        result.unwrap();
        // Method chosen, sign-in accepted, success, then the echo of what followed.
        let mut expected = vec![VERSION, USER_PASSWORD, 0x01, 0x00];
        expected.extend(reply(SUCCEEDED));
        expected.extend(b"ping");
        assert_eq!(answer, expected);
        assert_eq!(*opener.asked.lock().unwrap(), [("mongo-rs2".to_string(), 27017)]);
    }

    #[tokio::test]
    async fn ip_addresses_are_passed_on_as_written() {
        let opener = Fake::default();
        let v4 = session(&[USER_PASSWORD], "user", "secret", request(CONNECT, &[0x01, 10, 0, 0, 7], 27018));
        exchange(&opener, v4).await.1.unwrap();
        let mut v6 = vec![0x04];
        v6.extend("fd00::1".parse::<Ipv6Addr>().unwrap().octets());
        exchange(&opener, session(&[USER_PASSWORD], "user", "secret", request(CONNECT, &v6, 27019))).await.1.unwrap();
        assert_eq!(*opener.asked.lock().unwrap(), [("10.0.0.7".to_string(), 27018), ("fd00::1".to_string(), 27019)]);
    }

    #[tokio::test]
    async fn a_client_that_does_not_offer_a_password_is_refused() {
        let opener = Fake::default();
        let (answer, result) = exchange(&opener, vec![VERSION, 1, 0x00]).await;
        assert_eq!(answer, [VERSION, NO_ACCEPTABLE_METHOD]);
        assert!(result.is_err());
        assert!(opener.asked.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_wrong_user_or_password_is_refused() {
        for (user, password) in [("user", "secreT"), ("user", "secret2"), ("usr", "secret"), ("", "")] {
            let opener = Fake::default();
            let sent = session(&[USER_PASSWORD], user, password, request(CONNECT, &domain("db"), 27017));
            let (answer, result) = exchange(&opener, sent).await;
            assert_eq!(answer, [VERSION, USER_PASSWORD, 0x01, 0x01], "{user}/{password}");
            assert!(result.is_err());
            assert!(opener.asked.lock().unwrap().is_empty(), "{user}/{password}");
        }
    }

    #[tokio::test]
    async fn only_connect_and_known_address_types_are_served() {
        for (command, address, code) in [
            (0x02, domain("db"), COMMAND_NOT_SUPPORTED), // BIND
            (0x03, domain("db"), COMMAND_NOT_SUPPORTED), // UDP ASSOCIATE
            (CONNECT, vec![0x05, 1, 2, 3, 4], ADDRESS_TYPE_NOT_SUPPORTED),
            (CONNECT, vec![0x03, 0], ADDRESS_TYPE_NOT_SUPPORTED),
        ] {
            let opener = Fake::default();
            let (answer, result) = exchange(&opener, session(&[USER_PASSWORD], "user", "secret", request(command, &address, 27017))).await;
            let mut expected = vec![VERSION, USER_PASSWORD, 0x01, 0x00];
            expected.extend(reply(code));
            assert_eq!(answer, expected, "command {command}, address {address:?}");
            assert!(result.is_err());
            assert!(opener.asked.lock().unwrap().is_empty());
        }
    }

    #[tokio::test]
    async fn a_connection_the_ssh_server_will_not_make_gets_a_reply_that_says_why() {
        for (failure, code) in [
            (russh::ChannelOpenFailure::ConnectFailed, HOST_UNREACHABLE),
            (russh::ChannelOpenFailure::AdministrativelyProhibited, NOT_ALLOWED),
            (russh::ChannelOpenFailure::ResourceShortage, GENERAL_FAILURE),
        ] {
            let opener = Fake { fail: Some(failure), ..Fake::default() };
            let (answer, result) = exchange(&opener, session(&[USER_PASSWORD], "user", "secret", request(CONNECT, &domain("gone"), 27017))).await;
            assert_eq!(&answer[4..], reply(code));
            assert!(result.unwrap_err().to_string().contains("gone:27017"));
        }
    }

    #[tokio::test]
    async fn the_bridge_listens_on_loopback_with_credentials_of_its_own() {
        let first = open(Arc::new(Fake::default())).await.unwrap();
        let second = open(Arc::new(Fake::default())).await.unwrap();
        assert_ne!(first.port, second.port);
        assert_ne!(first.username, second.username);
        assert_ne!(first.password, second.password);
        assert_eq!((first.username.len(), first.password.len()), (32, 64));
        // Reachable on loopback.
        tokio::net::TcpStream::connect(("127.0.0.1", first.port)).await.unwrap();
        let port = first.port;
        drop(first);
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(tokio::net::TcpStream::connect(("127.0.0.1", port)).await.is_err(), "dropping the bridge closes it");
    }

    #[test]
    fn credentials_compare_whole_values() {
        assert!(same(b"secret", b"secret"));
        assert!(!same(b"secret", b"secreT"));
        assert!(!same(b"secret", b"secret!"));
        assert!(!same(b"", b"secret"));
    }
}
