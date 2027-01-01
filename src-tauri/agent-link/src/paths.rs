//! Where the agents files live: the app data folder Tauri uses for `com.sqlmate.db`.
use sha2::{Digest, Sha256};
use std::io;
use std::path::{Path, PathBuf};

/// The Tauri identifier: the app data folder's name.
pub const IDENTIFIER: &str = "com.sqlmate.db";
/// Tests and development point this at another folder.
pub const DIR_ENV: &str = "SQLMATE_AGENTS_DIR";
/// `sun_path` holds 104 bytes on macOS and 108 on Linux, the ending zero included.
const MAX_SOCKET_PATH: usize = 100;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Paths {
    dir: PathBuf,
}

impl Paths {
    pub fn at(dir: impl Into<PathBuf>) -> Self {
        Self { dir: dir.into() }
    }

    /// `SQLMATE_AGENTS_DIR` when set, else the app data folder.
    pub fn from_env() -> io::Result<Self> {
        if let Some(dir) = std::env::var_os(DIR_ENV).filter(|dir| !dir.is_empty()) {
            return Ok(Self::at(dir));
        }
        dirs::data_dir()
            .map(|dir| Self::at(dir.join(IDENTIFIER)))
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "The app data folder could not be found"))
    }

    pub fn data_dir(&self) -> &Path {
        &self.dir
    }

    /// Holds the socket, readable by this user only.
    pub fn socket_dir(&self) -> PathBuf {
        self.dir.join("agents")
    }

    pub fn socket_path(&self) -> io::Result<PathBuf> {
        let path = self.socket_dir().join("agents.sock");
        if path.as_os_str().len() >= MAX_SOCKET_PATH {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "The SqlMate data folder path is too long for the agents socket",
            ));
        }
        Ok(path)
    }

    pub fn key_path(&self) -> PathBuf {
        self.dir.join("agents.key")
    }

    pub fn settings_path(&self) -> PathBuf {
        self.dir.join("agents.json")
    }

    /// One pipe name per user profile, without asking Windows who the user is.
    pub fn pipe_name(&self) -> String {
        let digest = Sha256::digest(self.dir.to_string_lossy().as_bytes());
        let hex: String = digest.iter().take(8).map(|byte| format!("{byte:02x}")).collect();
        format!(r"\\.\pipe\sqlmate-agents-{hex}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_folder_comes_from_the_environment_when_set() {
        // The only test that touches the environment.
        let dir = tempfile::tempdir().unwrap();
        std::env::set_var(DIR_ENV, dir.path());
        let paths = Paths::from_env();
        std::env::remove_var(DIR_ENV);
        let paths = paths.unwrap();
        assert_eq!(paths.data_dir(), dir.path());
        assert_eq!(paths.key_path(), dir.path().join("agents.key"));
        assert_eq!(paths.settings_path(), dir.path().join("agents.json"));
        assert_eq!(paths.socket_path().unwrap(), dir.path().join("agents").join("agents.sock"));
    }

    #[test]
    fn a_socket_path_too_long_for_the_system_is_refused() {
        let long = PathBuf::from("/tmp").join("x".repeat(90));
        let error = Paths::at(&long).socket_path().unwrap_err();
        assert_eq!(error.to_string(), "The SqlMate data folder path is too long for the agents socket");
        assert!(Paths::at("/tmp/short").socket_path().is_ok());
    }

    #[test]
    fn each_folder_gets_its_own_stable_pipe_name() {
        let a = Paths::at("C:\\Users\\a\\AppData\\Roaming\\com.sqlmate.db").pipe_name();
        assert_eq!(a, Paths::at("C:\\Users\\a\\AppData\\Roaming\\com.sqlmate.db").pipe_name());
        assert_ne!(a, Paths::at("C:\\Users\\b\\AppData\\Roaming\\com.sqlmate.db").pipe_name());
        let suffix = a.strip_prefix(r"\\.\pipe\sqlmate-agents-").expect("pipe prefix");
        assert_eq!(suffix.len(), 16);
        assert!(suffix.chars().all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()));
    }
}
