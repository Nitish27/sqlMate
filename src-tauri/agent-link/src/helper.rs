//! `sqlmate-db --mcp`: what an AI client starts. It finds the running app (opening it when
//! needed), proves it holds the key, then carries the client's lines to the app and back. When it
//! cannot reach the app, it answers each request with an error the client can show.
use crate::handshake::{client_side, read_key, HandshakeError};
use crate::paths::Paths;
use crate::transport::connect;
use std::io;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};

pub const NOT_RUNNING: &str = "SqlMate is not running and could not be opened.";
pub const TURNED_OFF: &str = "AI agents are turned off in SqlMate (Preferences > AI agents).";
pub const START_IT: &str = "Start SqlMate, then try again.";
/// Set by tests and CI: never open the app.
pub const NO_LAUNCH_ENV: &str = "SQLMATE_AGENTS_NO_LAUNCH";
/// MCP messages can be large; a longer line is dropped.
pub const MAX_MESSAGE: usize = 16 * 1024 * 1024;
/// How long an app that was just opened may take to start listening.
const STARTUP: Duration = Duration::from_secs(20);
const POLL: Duration = Duration::from_millis(250);
/// After the client closes its end, how long the app may take to finish its answers.
const LAST_ANSWERS: Duration = Duration::from_secs(5);

/// Runs the helper on stdin and stdout and returns the exit code.
pub fn main() -> i32 {
    let runtime = match tokio::runtime::Builder::new_current_thread().enable_all().build() {
        Ok(runtime) => runtime,
        Err(error) => {
            eprintln!("sqlmate-db --mcp: {error}");
            return 1;
        }
    };
    runtime.block_on(async {
        let (input, output) = (tokio::io::stdin(), tokio::io::stdout());
        let paths = match Paths::from_env() {
            Ok(paths) => paths,
            Err(error) => return answer_errors(input, output, &error.to_string()).await,
        };
        let launch = std::env::var_os(NO_LAUNCH_ENV).is_none_or(|value| value.is_empty());
        run_helper_with(&paths, input, output, || if launch { open_installed_app() } else { Err(NOT_RUNNING.into()) }).await
    })
}

/// The helper with its input, output and way of opening the app given, for tests.
pub async fn run_helper_with<R, W, O>(paths: &Paths, input: R, output: W, open: O) -> i32
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
    O: FnOnce() -> Result<(), String>,
{
    let key = match read_key(&paths.key_path()) {
        Ok(key) => key,
        // The app writes the key when agents are first turned on.
        Err(error) if error.kind() == io::ErrorKind::NotFound => return answer_errors(input, output, TURNED_OFF).await,
        Err(error) => return answer_errors(input, output, &format!("The agents key could not be read: {error}")).await,
    };
    let stream = match connect(paths).await {
        Ok(stream) => stream,
        Err(error) if error.kind() == io::ErrorKind::PermissionDenied => {
            return answer_errors(input, output, &error.to_string()).await;
        }
        Err(_) => {
            if let Err(message) = open() {
                return answer_errors(input, output, &message).await;
            }
            match wait_for_app(paths).await {
                Some(stream) => stream,
                None => return answer_errors(input, output, NOT_RUNNING).await,
            }
        }
    };
    let mut stream = BufReader::new(stream);
    match client_side(&mut stream, &key).await {
        Ok(()) => {}
        Err(HandshakeError::Refused(message)) => return answer_errors(input, output, &message).await,
        Err(error) => return answer_errors(input, output, &error.to_string()).await,
    }
    carry(input, output, stream).await
}

async fn wait_for_app(paths: &Paths) -> Option<crate::transport::Stream> {
    let deadline = tokio::time::Instant::now() + STARTUP;
    while tokio::time::Instant::now() < deadline {
        tokio::time::sleep(POLL).await;
        if let Ok(stream) = connect(paths).await {
            return Some(stream);
        }
    }
    None
}

/// Client lines to the app, the app's lines to the client, until the app closes. When the client
/// closes first, the app is told and gets a moment to finish.
async fn carry<R, W, S>(mut input: R, mut output: W, stream: S) -> i32
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
    S: AsyncRead + AsyncWrite + Unpin,
{
    let (mut from_app, mut to_app) = tokio::io::split(stream);
    let upstream = async {
        pump(&mut input, &mut to_app).await.ok();
        to_app.shutdown().await.ok();
    };
    let downstream = pump(&mut from_app, &mut output);
    tokio::pin!(upstream, downstream);
    tokio::select! {
        _ = &mut downstream => return 0,
        _ = &mut upstream => {}
    }
    tokio::time::timeout(LAST_ANSWERS, downstream).await.ok();
    0
}

/// Copies and flushes every chunk, so each message leaves at once.
async fn pump<R: AsyncRead + Unpin, W: AsyncWrite + Unpin>(reader: &mut R, writer: &mut W) -> io::Result<()> {
    let mut buffer = vec![0u8; 64 * 1024];
    loop {
        let read = reader.read(&mut buffer).await?;
        if read == 0 {
            return Ok(());
        }
        writer.write_all(&buffer[..read]).await?;
        writer.flush().await?;
    }
}

/// Answers the first request with the message, so the client can show it, then ends.
async fn answer_errors<R: AsyncRead + Unpin, W: AsyncWrite + Unpin>(input: R, mut output: W, message: &str) -> i32 {
    eprintln!("sqlmate-db --mcp: {message}");
    let mut input = BufReader::new(input);
    let mut line = Vec::new();
    loop {
        line.clear();
        let read = match (&mut input).take(MAX_MESSAGE as u64 + 1).read_until(b'\n', &mut line).await {
            Ok(0) | Err(_) => return 1,
            Ok(read) => read,
        };
        if read > MAX_MESSAGE {
            // Too long to be a request worth answering: skip the rest of it.
            continue;
        }
        let Ok(serde_json::Value::Object(request)) = serde_json::from_slice::<serde_json::Value>(&line) else {
            continue;
        };
        let Some(id) = request.get("id").filter(|id| !id.is_null()) else {
            continue;
        };
        let answer = serde_json::json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32000, "message": message } });
        let mut bytes = answer.to_string().into_bytes();
        bytes.push(b'\n');
        output.write_all(&bytes).await.ok();
        output.flush().await.ok();
        return 1;
    }
}

/// Opens the installed app without bringing it to the front. Development builds are not opened:
/// they need their dev server.
pub fn open_installed_app() -> Result<(), String> {
    if cfg!(debug_assertions) {
        return Err(START_IT.into());
    }
    let exe = std::env::current_exe().map_err(|_| START_IT.to_string())?;
    platform_open(&exe)
}

#[cfg(target_os = "macos")]
fn platform_open(exe: &std::path::Path) -> Result<(), String> {
    // SqlMate.app/Contents/MacOS/sqlmate-db
    let bundle = exe.parent().and_then(|macos| macos.parent()).and_then(|contents| contents.parent());
    let Some(bundle) = bundle.filter(|bundle| bundle.extension().is_some_and(|ext| ext == "app")) else {
        return Err(START_IT.into());
    };
    let status = std::process::Command::new("/usr/bin/open")
        .arg("-g")
        .arg("-a")
        .arg(bundle)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .map_err(|_| NOT_RUNNING.to_string())?;
    if status.success() { Ok(()) } else { Err(NOT_RUNNING.into()) }
}

#[cfg(windows)]
fn platform_open(exe: &std::path::Path) -> Result<(), String> {
    use std::os::windows::process::CommandExt;
    const DETACHED_PROCESS: u32 = 0x0000_0008;
    const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    std::process::Command::new(exe)
        .creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map(|_| ())
        .map_err(|_| NOT_RUNNING.to_string())
}

#[cfg(not(any(target_os = "macos", windows)))]
fn platform_open(_: &std::path::Path) -> Result<(), String> {
    Err(START_IT.into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::handshake::{server_side, write_new_key};
    use crate::transport::{bind, Bound};
    use serde_json::Value;
    use std::time::Duration;
    use tokio::io::{duplex, AsyncBufReadExt, AsyncWriteExt, BufReader, DuplexStream};

    fn short_temp_dir() -> tempfile::TempDir {
        #[cfg(unix)]
        return tempfile::Builder::new().prefix("sqlm").tempdir_in("/tmp").unwrap();
        #[cfg(windows)]
        return tempfile::tempdir().unwrap();
    }

    /// A stand-in for the app: checks the helper, then sends every line back.
    async fn fake_app(paths: Paths, key: [u8; 32], refuse: Option<&'static str>) {
        let mut listener = match bind(&paths).await.unwrap() {
            Bound::Listening(listener) => listener,
            Bound::TakenByAnother => panic!("taken"),
        };
        let stream = listener.accept().await.unwrap();
        let mut stream = BufReader::new(stream);
        if server_side(&mut stream, &key, refuse).await.is_err() {
            return;
        }
        let mut line = String::new();
        while stream.read_line(&mut line).await.unwrap() > 0 {
            stream.write_all(line.as_bytes()).await.unwrap();
            stream.flush().await.unwrap();
            line.clear();
        }
    }

    struct Client {
        to_helper: DuplexStream,
        from_helper: BufReader<DuplexStream>,
        helper: tokio::task::JoinHandle<i32>,
    }

    fn start(paths: &Paths, open: impl FnOnce() -> Result<(), String> + Send + 'static) -> Client {
        let (to_helper, helper_in) = duplex(1 << 16);
        let (helper_out, from_helper) = duplex(1 << 16);
        let paths = paths.clone();
        let helper = tokio::spawn(async move { run_helper_with(&paths, helper_in, helper_out, open).await });
        Client { to_helper, from_helper: BufReader::new(from_helper), helper }
    }

    impl Client {
        async fn send(&mut self, line: &str) {
            self.to_helper.write_all(format!("{line}\n").as_bytes()).await.unwrap();
        }

        async fn receive(&mut self) -> Value {
            let mut line = String::new();
            tokio::time::timeout(Duration::from_secs(10), self.from_helper.read_line(&mut line)).await.unwrap().unwrap();
            serde_json::from_str(&line).unwrap()
        }

        async fn finish(self) -> i32 {
            drop(self.to_helper);
            tokio::time::timeout(Duration::from_secs(10), self.helper).await.unwrap().unwrap()
        }
    }

    fn error_message(answer: &Value) -> &str {
        assert_eq!(answer["error"]["code"], -32000, "{answer}");
        answer["error"]["message"].as_str().unwrap()
    }

    fn never() -> Result<(), String> {
        Err(NOT_RUNNING.into())
    }

    #[tokio::test]
    async fn lines_pass_through_both_ways() {
        let dir = short_temp_dir();
        let paths = Paths::at(dir.path());
        let key = write_new_key(&paths.key_path()).unwrap();
        let app = tokio::spawn(fake_app(paths.clone(), key, None));
        tokio::time::sleep(Duration::from_millis(100)).await;
        let mut client = start(&paths, never);
        client.send(r#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#).await;
        assert_eq!(client.receive().await["method"], "ping");
        client.send(r#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#).await;
        assert_eq!(client.receive().await["id"], 2);
        assert_eq!(client.finish().await, 0);
        app.await.unwrap();
    }

    #[tokio::test]
    async fn without_a_key_the_client_is_told_agents_are_off() {
        let dir = short_temp_dir();
        let mut client = start(&Paths::at(dir.path()), never);
        client.send(r#"{"jsonrpc":"2.0","id":7,"method":"initialize","params":{}}"#).await;
        let answer = client.receive().await;
        assert_eq!(answer["id"], 7);
        assert_eq!(answer["jsonrpc"], "2.0");
        assert_eq!(error_message(&answer), TURNED_OFF);
        assert_eq!(client.finish().await, 1);
    }

    #[tokio::test]
    async fn when_the_app_cannot_be_opened_the_client_is_told() {
        let dir = short_temp_dir();
        let paths = Paths::at(dir.path());
        write_new_key(&paths.key_path()).unwrap();
        let mut client = start(&paths, never);
        client.send(r#"{"jsonrpc":"2.0","id":"a","method":"initialize"}"#).await;
        let answer = client.receive().await;
        assert_eq!(answer["id"], "a");
        assert_eq!(error_message(&answer), NOT_RUNNING);
        assert_eq!(client.finish().await, 1);
    }

    #[tokio::test]
    async fn a_refusal_from_the_app_reaches_the_client() {
        let dir = short_temp_dir();
        let paths = Paths::at(dir.path());
        let key = write_new_key(&paths.key_path()).unwrap();
        let app = tokio::spawn(fake_app(paths.clone(), key, Some(TURNED_OFF)));
        tokio::time::sleep(Duration::from_millis(100)).await;
        let mut client = start(&paths, never);
        client.send(r#"{"jsonrpc":"2.0","id":3,"method":"initialize"}"#).await;
        assert_eq!(error_message(&client.receive().await), TURNED_OFF);
        assert_eq!(client.finish().await, 1);
        app.await.unwrap();
    }

    #[tokio::test]
    async fn notifications_get_no_answer() {
        let dir = short_temp_dir();
        let mut client = start(&Paths::at(dir.path()), never);
        client.send(r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#).await;
        client.send("not json").await;
        client.send(r#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#).await;
        assert_eq!(client.receive().await["id"], 2);
        assert_eq!(client.finish().await, 1);
    }

    #[tokio::test]
    async fn an_app_opened_by_the_helper_is_found_once_it_listens() {
        let dir = short_temp_dir();
        let paths = Paths::at(dir.path());
        let key = write_new_key(&paths.key_path()).unwrap();
        let later = paths.clone();
        let mut client = start(&paths, move || {
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_millis(600)).await;
                fake_app(later, key, None).await;
            });
            Ok(())
        });
        client.send(r#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#).await;
        assert_eq!(client.receive().await["id"], 1);
        assert_eq!(client.finish().await, 0);
    }
}
