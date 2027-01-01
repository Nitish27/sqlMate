//! The first three lines on the socket. Both sides prove they hold the key in `agents.key`
//! without sending it:
//!
//! 1. app → helper: `{"sqlmateAgents":1,"nonce":"<base64 32 bytes>"}`
//! 2. helper → app: `{"proof":"<HMAC(key, "helper:" + app nonce)>","nonce":"<base64 32 bytes>"}`
//! 3. app → helper: `{"ok":true,"proof":"<HMAC(key, "app:" + helper nonce)>"}`, or
//!    `{"ok":false,"message":"…"}`
//!
//! A refusal only ends the session, so the helper shows its text without a proof. The app checks
//! the helper's proof before it says anything else, so a program without the key cannot learn
//! whether agents are turned on.
use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine;
use hmac::{Hmac, Mac};
use serde::{Deserialize, Serialize};
use sha2::Sha256;
use std::fmt;
use std::io::{self, Write};
use std::path::Path;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};

/// The longest handshake line, its newline excluded.
pub const MAX_LINE: usize = 1024;
pub const VERSION: u32 = 1;
pub const WRONG_KEY: &str = "SqlMate could not check this helper. Restart SqlMate and try again.";
/// How long each side waits for the other's line.
const WAIT: Duration = Duration::from_secs(5);

type HmacSha256 = Hmac<Sha256>;

#[derive(Debug)]
pub enum HandshakeError {
    Io(io::Error),
    TimedOut,
    LineTooLong,
    Malformed,
    /// App side: the helper's proof was wrong.
    WrongKey,
    /// The app said no, with the text to show.
    Refused(String),
    /// Helper side: the other end could not prove it is SqlMate.
    NotSqlMate,
}

impl fmt::Display for HandshakeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(error) => write!(f, "The connection to SqlMate failed: {error}"),
            Self::TimedOut => f.write_str("SqlMate did not answer in time."),
            Self::LineTooLong | Self::Malformed => f.write_str("SqlMate answered in a form this helper does not understand. Update SqlMate."),
            Self::WrongKey => f.write_str(WRONG_KEY),
            Self::Refused(message) => f.write_str(message),
            Self::NotSqlMate => f.write_str("Not SqlMate: the program on the agents socket could not prove it is SqlMate."),
        }
    }
}

impl std::error::Error for HandshakeError {}

impl From<io::Error> for HandshakeError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Hello {
    sqlmate_agents: u32,
    nonce: String,
}

#[derive(Serialize, Deserialize)]
struct Proof {
    proof: String,
    nonce: String,
}

#[derive(Serialize, Deserialize)]
struct Verdict {
    ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    proof: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    message: Option<String>,
}

/// The app's side. With `refuse`, a helper that holds the key is told why it may not go on.
pub async fn server_side<S: AsyncRead + AsyncWrite + Unpin>(
    stream: &mut BufReader<S>,
    key: &[u8; 32],
    refuse: Option<&str>,
) -> Result<(), HandshakeError> {
    let nonce = random_bytes()?;
    send(stream, &Hello { sqlmate_agents: VERSION, nonce: BASE64.encode(nonce) }).await?;
    let answer: Proof = receive(stream).await?;
    let helper_nonce = decode_nonce(&answer.nonce)?;
    let proof = BASE64.decode(&answer.proof).map_err(|_| HandshakeError::Malformed)?;
    if mac(key, b"helper:", &nonce).verify_slice(&proof).is_err() {
        send(stream, &Verdict { ok: false, proof: None, message: Some(WRONG_KEY.into()) }).await?;
        return Err(HandshakeError::WrongKey);
    }
    if let Some(message) = refuse {
        send(stream, &Verdict { ok: false, proof: None, message: Some(message.into()) }).await?;
        return Err(HandshakeError::Refused(message.into()));
    }
    let own = mac(key, b"app:", &helper_nonce).finalize().into_bytes();
    send(stream, &Verdict { ok: true, proof: Some(BASE64.encode(own)), message: None }).await
}

/// The helper's side.
pub async fn client_side<S: AsyncRead + AsyncWrite + Unpin>(stream: &mut BufReader<S>, key: &[u8; 32]) -> Result<(), HandshakeError> {
    let hello: Hello = receive(stream).await?;
    if hello.sqlmate_agents != VERSION {
        return Err(HandshakeError::Malformed);
    }
    let app_nonce = decode_nonce(&hello.nonce)?;
    let nonce = random_bytes()?;
    let proof = mac(key, b"helper:", &app_nonce).finalize().into_bytes();
    send(stream, &Proof { proof: BASE64.encode(proof), nonce: BASE64.encode(nonce) }).await?;
    let verdict: Verdict = receive(stream).await?;
    if !verdict.ok {
        return Err(HandshakeError::Refused(verdict.message.unwrap_or_else(|| WRONG_KEY.into())));
    }
    let proof = verdict.proof.ok_or(HandshakeError::NotSqlMate)?;
    let proof = BASE64.decode(proof).map_err(|_| HandshakeError::NotSqlMate)?;
    mac(key, b"app:", &nonce).verify_slice(&proof).map_err(|_| HandshakeError::NotSqlMate)
}

pub fn read_key(path: &Path) -> io::Result<[u8; 32]> {
    std::fs::read(path)?
        .try_into()
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "The agents key file is damaged"))
}

/// A new random key, readable by this user only, put in place in one step.
pub fn write_new_key(path: &Path) -> io::Result<[u8; 32]> {
    let key = random_bytes()?;
    let folder = path.parent().ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "The key path has no folder"))?;
    std::fs::create_dir_all(folder)?;
    let temp = folder.join(format!(".agents.key.{}.tmp", hex(&random_bytes()?[..8])));
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let written = options.open(&temp).and_then(|mut file| {
        file.write_all(&key)?;
        file.sync_all()
    });
    if let Err(error) = written.and_then(|_| std::fs::rename(&temp, path)) {
        std::fs::remove_file(&temp).ok();
        return Err(error);
    }
    Ok(key)
}

fn mac(key: &[u8; 32], label: &[u8], nonce: &[u8; 32]) -> HmacSha256 {
    let mut mac = HmacSha256::new_from_slice(key).expect("HMAC takes any key length");
    mac.update(label);
    mac.update(nonce);
    mac
}

fn random_bytes() -> io::Result<[u8; 32]> {
    let mut bytes = [0u8; 32];
    getrandom::getrandom(&mut bytes).map_err(|error| io::Error::other(error.to_string()))?;
    Ok(bytes)
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn decode_nonce(text: &str) -> Result<[u8; 32], HandshakeError> {
    BASE64.decode(text).ok().and_then(|bytes| bytes.try_into().ok()).ok_or(HandshakeError::Malformed)
}

async fn send<S: AsyncRead + AsyncWrite + Unpin, T: Serialize>(stream: &mut BufReader<S>, value: &T) -> Result<(), HandshakeError> {
    let mut line = serde_json::to_vec(value).map_err(|_| HandshakeError::Malformed)?;
    line.push(b'\n');
    tokio::time::timeout(WAIT, async {
        stream.write_all(&line).await?;
        stream.flush().await
    })
    .await
    .map_err(|_| HandshakeError::TimedOut)??;
    Ok(())
}

/// One line of at most `MAX_LINE` bytes, read without going past its newline.
async fn receive<S: AsyncRead + Unpin, T: for<'de> Deserialize<'de>>(stream: &mut BufReader<S>) -> Result<T, HandshakeError> {
    let mut line = Vec::new();
    let read = tokio::time::timeout(WAIT, (&mut *stream).take(MAX_LINE as u64 + 1).read_until(b'\n', &mut line))
        .await
        .map_err(|_| HandshakeError::TimedOut)??;
    if line.last() != Some(&b'\n') {
        return Err(if read > MAX_LINE { HandshakeError::LineTooLong } else { HandshakeError::Io(io::ErrorKind::UnexpectedEof.into()) });
    }
    line.pop();
    serde_json::from_slice(&line).map_err(|_| HandshakeError::Malformed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{duplex, AsyncBufReadExt, AsyncWriteExt};

    const KEY: [u8; 32] = [7; 32];
    const OTHER: [u8; 32] = [9; 32];

    async fn both(server_key: [u8; 32], helper_key: [u8; 32], refuse: Option<&'static str>) -> (Result<(), HandshakeError>, Result<(), HandshakeError>) {
        let (a, b) = duplex(4096);
        let server = tokio::spawn(async move { server_side(&mut BufReader::new(a), &server_key, refuse).await });
        let helper = client_side(&mut BufReader::new(b), &helper_key).await;
        (server.await.unwrap(), helper)
    }

    #[tokio::test]
    async fn both_sides_with_the_same_key_agree() {
        let (server, helper) = both(KEY, KEY, None).await;
        server.unwrap();
        helper.unwrap();
    }

    #[tokio::test]
    async fn a_helper_with_another_key_is_told_to_restart() {
        let (server, helper) = both(KEY, OTHER, None).await;
        assert!(matches!(server, Err(HandshakeError::WrongKey)), "{server:?}");
        match helper {
            Err(HandshakeError::Refused(message)) => assert_eq!(message, WRONG_KEY),
            other => panic!("{other:?}"),
        }
    }

    #[tokio::test]
    async fn an_app_that_cannot_prove_the_key_is_not_trusted() {
        let (a, b) = duplex(4096);
        // Answers yes without checking, with a proof made from another key.
        let fake = tokio::spawn(async move {
            let mut a = BufReader::new(a);
            a.write_all(format!("{{\"sqlmateAgents\":1,\"nonce\":\"{}\"}}\n", base64_of(&[1; 32])).as_bytes()).await.unwrap();
            let mut line = String::new();
            a.read_line(&mut line).await.unwrap();
            a.write_all(format!("{{\"ok\":true,\"proof\":\"{}\"}}\n", base64_of(&[2; 32])).as_bytes()).await.unwrap();
        });
        let helper = client_side(&mut BufReader::new(b), &KEY).await;
        assert!(matches!(helper, Err(HandshakeError::NotSqlMate)), "{helper:?}");
        fake.await.unwrap();
    }

    #[tokio::test]
    async fn a_refusal_reaches_a_helper_that_holds_the_key() {
        let off = "AI agents are turned off in SqlMate (Preferences > AI agents).";
        let (server, helper) = both(KEY, KEY, Some(off)).await;
        assert!(matches!(server, Err(HandshakeError::Refused(_))), "{server:?}");
        match helper {
            Err(HandshakeError::Refused(message)) => assert_eq!(message, off),
            other => panic!("{other:?}"),
        }
    }

    #[tokio::test]
    async fn without_the_key_the_refusal_text_is_never_sent() {
        let off = "AI agents are turned off in SqlMate (Preferences > AI agents).";
        let (_, helper) = both(KEY, OTHER, Some(off)).await;
        match helper {
            Err(HandshakeError::Refused(message)) => assert_eq!(message, WRONG_KEY),
            other => panic!("{other:?}"),
        }
    }

    #[tokio::test]
    async fn an_overlong_line_is_refused() {
        let (a, b) = duplex(8192);
        let fake = tokio::spawn(async move {
            let mut a = a;
            a.write_all(&[b'x'; 2048]).await.unwrap();
            a
        });
        let helper = client_side(&mut BufReader::new(b), &KEY).await;
        assert!(matches!(helper, Err(HandshakeError::LineTooLong)), "{helper:?}");
        drop(fake.await.unwrap());
    }

    #[tokio::test(start_paused = true)]
    async fn a_silent_peer_times_out() {
        let (_a, b) = duplex(4096);
        let started = tokio::time::Instant::now();
        let helper = client_side(&mut BufReader::new(b), &KEY).await;
        assert!(matches!(helper, Err(HandshakeError::TimedOut)), "{helper:?}");
        assert_eq!(started.elapsed().as_secs(), 5);
    }

    #[test]
    fn a_new_key_reads_back_and_only_its_owner_can_read_it() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sub").join("agents.key");
        let first = write_new_key(&path).unwrap();
        assert_eq!(read_key(&path).unwrap(), first);
        let second = write_new_key(&path).unwrap();
        assert_ne!(first, second);
        assert_eq!(read_key(&path).unwrap(), second);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        }
        std::fs::write(&path, b"short").unwrap();
        assert!(read_key(&path).is_err());
        let leftovers: Vec<_> = std::fs::read_dir(path.parent().unwrap()).unwrap().map(|e| e.unwrap().file_name()).collect();
        assert_eq!(leftovers, vec![std::ffi::OsString::from("agents.key")]);
    }

    fn base64_of(bytes: &[u8]) -> String {
        use base64::Engine;
        base64::engine::general_purpose::STANDARD.encode(bytes)
    }
}
