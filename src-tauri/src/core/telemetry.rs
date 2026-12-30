use reqwest::Client;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use uuid::Uuid;

const TELEMETRY_BASE_URL: &str = "https://sqlmate-telemetry.nitishthakur-p3.workers.dev";
const HEARTBEAT_INTERVAL: Duration = Duration::from_secs(180);
const TELEMETRY_APP_DIR: &str = "sqlmate";
const TELEMETRY_STATE_FILE: &str = "telemetry.json";

/// Whether pings may be sent right now: the saved choice, unless `DO_NOT_TRACK` says otherwise.
/// Checked before every ping, so turning usage data off takes effect at once.
static SENDING: AtomicBool = AtomicBool::new(false);

#[derive(Debug, Serialize, Deserialize)]
struct TelemetryState {
    /// Empty until the first ping is sent, so turning usage data off first makes no ID.
    #[serde(default)]
    installation_id: String,
    /// The user's choice in Preferences > Privacy. Files from earlier versions lack it: on.
    #[serde(default = "usage_data_on_by_default")]
    enabled: bool,
}

fn usage_data_on_by_default() -> bool {
    true
}

impl Default for TelemetryState {
    fn default() -> Self {
        Self { installation_id: String::new(), enabled: usage_data_on_by_default() }
    }
}

/// What Preferences > Privacy shows.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TelemetryPreference {
    /// The user's choice.
    pub enabled: bool,
    /// `DO_NOT_TRACK` is set, so nothing is sent whatever the choice.
    pub do_not_track: bool,
}

#[derive(Debug, Serialize)]
struct TelemetryPayload<'a> {
    installation_id: &'a str,
    app_version: &'a str,
    platform: &'a str,
    channel: &'a str,
}

#[derive(Clone)]
pub struct TelemetryClient {
    http_client: Client,
    installation_id: String,
    app_version: String,
    platform: String,
    channel: String,
}

impl TelemetryClient {
    pub fn new(app_version: String) -> Result<Self, String> {
        Ok(Self::for_installation(load_or_create_installation_id()?, app_version))
    }

    fn for_installation(installation_id: String, app_version: String) -> Self {
        let platform = std::env::consts::OS;
        Self {
            http_client: Client::new(),
            installation_id,
            app_version,
            platform: platform.to_string(),
            channel: std::env::var("SQLMATE_DISTRIBUTION_CHANNEL")
                .unwrap_or_else(|_| default_channel(platform).to_string()),
        }
    }

    pub async fn send_session(&self) -> Result<(), String> {
        self.send("session").await
    }

    pub async fn send_heartbeat(&self) -> Result<(), String> {
        self.send("heartbeat").await
    }

    async fn send(&self, event_name: &str) -> Result<(), String> {
        let payload = TelemetryPayload {
            installation_id: &self.installation_id,
            app_version: &self.app_version,
            platform: &self.platform,
            channel: &self.channel,
        };

        let response = self
            .http_client
            .post(format!("{}/v1/telemetry/{}", TELEMETRY_BASE_URL, event_name))
            .json(&payload)
            .send()
            .await
            .map_err(|error| format!("Telemetry {} request failed: {}", event_name, error))?;

        if !response.status().is_success() {
            let status = response.status();
            let body = response.text().await.unwrap_or_default();
            return Err(format!(
                "Telemetry {} request failed with status {}: {}",
                event_name, status, body
            ));
        }

        Ok(())
    }
}

pub fn start(app_version: String) {
    // Development runs are not usage.
    if cfg!(debug_assertions) {
        return;
    }
    let enabled = match telemetry_state_path().and_then(|path| read_state(&path)) {
        Ok(state) => state.enabled,
        Err(error) => {
            eprintln!("Telemetry initialization failed: {}", error);
            return;
        }
    };
    SENDING.store(should_send(enabled, do_not_track()), Ordering::SeqCst);

    tauri::async_runtime::spawn(async move {
        let mut telemetry_client: Option<TelemetryClient> = None;
        let mut session_sent = false;
        // The first tick completes at once: a session ping goes out at start when usage data is on.
        let mut interval = tokio::time::interval(HEARTBEAT_INTERVAL);

        loop {
            interval.tick().await;
            if !SENDING.load(Ordering::SeqCst) {
                continue;
            }
            if telemetry_client.is_none() {
                match TelemetryClient::new(app_version.clone()) {
                    Ok(client) => telemetry_client = Some(client),
                    Err(error) => {
                        eprintln!("Telemetry initialization failed: {}", error);
                        continue;
                    }
                }
            }
            let Some(client) = telemetry_client.as_ref() else { continue };
            let result = if session_sent {
                client.send_heartbeat().await
            } else {
                client.send_session().await
            };
            session_sent = true;
            if let Err(error) = result {
                eprintln!("{}", error);
            }
        }
    });
}

/// The choice and whether `DO_NOT_TRACK` overrides it, for Preferences > Privacy.
pub fn preference() -> Result<TelemetryPreference, String> {
    let state = read_state(&telemetry_state_path()?)?;
    Ok(TelemetryPreference { enabled: state.enabled, do_not_track: do_not_track() })
}

/// Saves the choice and applies it at once: no further pings once it is off.
pub fn set_enabled(enabled: bool) -> Result<TelemetryPreference, String> {
    set_enabled_at(&telemetry_state_path()?, enabled)?;
    SENDING.store(should_send(enabled, do_not_track()), Ordering::SeqCst);
    preference()
}

fn should_send(enabled: bool, do_not_track: bool) -> bool {
    enabled && !do_not_track
}

/// `DO_NOT_TRACK=1` (see consoledonottrack.com), from the environment or the per-user `.env`.
fn do_not_track() -> bool {
    do_not_track_from(std::env::var("DO_NOT_TRACK").ok().as_deref())
}

fn do_not_track_from(value: Option<&str>) -> bool {
    matches!(
        value.map(|value| value.trim().to_ascii_lowercase()).as_deref(),
        Some("1" | "true" | "yes")
    )
}

/// Windows has two installers, .exe and .msi, and the installed app cannot tell which was used.
fn default_channel(platform: &str) -> &str {
    if platform == "macos" {
        "dmg"
    } else {
        platform
    }
}

fn load_or_create_installation_id() -> Result<String, String> {
    load_or_create_installation_id_at(&telemetry_state_path()?)
}

fn load_or_create_installation_id_at(path: &Path) -> Result<String, String> {
    let mut state = read_state(path)?;
    if state.installation_id.trim().is_empty() {
        state.installation_id = Uuid::new_v4().to_string();
        write_state(path, &state)?;
    }
    Ok(state.installation_id)
}

fn set_enabled_at(path: &Path, enabled: bool) -> Result<(), String> {
    let mut state = read_state(path)?;
    state.enabled = enabled;
    write_state(path, &state)
}

fn read_state(path: &Path) -> Result<TelemetryState, String> {
    if !path.exists() {
        return Ok(TelemetryState::default());
    }
    let raw = fs::read_to_string(path)
        .map_err(|error| format!("Failed to read telemetry state: {}", error))?;
    serde_json::from_str(&raw)
        .map_err(|error| format!("Failed to parse telemetry state: {}", error))
}

fn write_state(path: &Path, state: &TelemetryState) -> Result<(), String> {
    let serialized = serde_json::to_string_pretty(state)
        .map_err(|error| format!("Failed to serialize telemetry state: {}", error))?;
    if let Some(parent_dir) = path.parent() {
        fs::create_dir_all(parent_dir)
            .map_err(|error| format!("Failed to create telemetry directory: {}", error))?;
    }
    fs::write(path, serialized)
        .map_err(|error| format!("Failed to persist telemetry state: {}", error))
}

fn telemetry_state_path() -> Result<PathBuf, String> {
    let base_dir = dirs::data_local_dir()
        .or_else(dirs::data_dir)
        .ok_or_else(|| "No local data directory available for telemetry.".to_string())?;

    Ok(base_dir.join(TELEMETRY_APP_DIR).join(TELEMETRY_STATE_FILE))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_platform_reports_itself_and_its_own_installer() {
        assert_eq!(default_channel("macos"), "dmg");
        assert_eq!(default_channel("windows"), "windows");
        assert_eq!(default_channel("linux"), "linux");
        let client = TelemetryClient::for_installation("id".into(), "0.0.0".into());
        assert_eq!(client.platform, std::env::consts::OS);
    }

    fn scratch_state_path() -> PathBuf {
        std::env::temp_dir()
            .join(format!("sqlmate-telemetry-test-{}", Uuid::new_v4()))
            .join(TELEMETRY_STATE_FILE)
    }

    #[test]
    fn usage_data_is_on_until_the_user_turns_it_off() {
        let path = scratch_state_path();
        assert!(read_state(&path).unwrap().enabled, "no file yet");

        // A file written by an earlier version has only the installation ID.
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let earlier = r#"{ "installation_id": "11111111-1111-4111-8111-111111111111" }"#;
        fs::write(&path, earlier).unwrap();
        assert!(read_state(&path).unwrap().enabled, "file from an earlier version");
        fs::remove_dir_all(path.parent().unwrap()).ok();
    }

    #[test]
    fn turning_usage_data_off_is_saved_and_keeps_the_installation_id() {
        let path = scratch_state_path();
        let id = load_or_create_installation_id_at(&path).unwrap();

        set_enabled_at(&path, false).unwrap();
        let state = read_state(&path).unwrap();
        assert!(!state.enabled);
        assert_eq!(state.installation_id, id);

        set_enabled_at(&path, true).unwrap();
        assert!(read_state(&path).unwrap().enabled);
        assert_eq!(load_or_create_installation_id_at(&path).unwrap(), id);
        fs::remove_dir_all(path.parent().unwrap()).ok();
    }

    #[test]
    fn turning_usage_data_off_before_any_was_sent_makes_no_installation_id() {
        let path = scratch_state_path();
        set_enabled_at(&path, false).unwrap();
        let state = read_state(&path).unwrap();
        assert!(!state.enabled);
        assert!(state.installation_id.is_empty());
        fs::remove_dir_all(path.parent().unwrap()).ok();
    }

    #[test]
    fn do_not_track_turns_usage_data_off() {
        for value in ["1", "true", "TRUE", " yes "] {
            assert!(do_not_track_from(Some(value)), "{value:?}");
        }
        for value in [None, Some(""), Some("0"), Some("false"), Some("no")] {
            assert!(!do_not_track_from(value), "{value:?}");
        }
    }

    #[test]
    fn usage_data_is_sent_only_when_on_and_not_blocked_by_do_not_track() {
        assert!(should_send(true, false));
        assert!(!should_send(false, false));
        assert!(!should_send(true, true));
        assert!(!should_send(false, true));
    }
}
