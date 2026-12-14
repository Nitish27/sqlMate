//! Open DuckDB files.
//!
//! DuckDB must open a file only once in a process: a second instance can damage it, and closing
//! either one releases the lock that keeps other programs away. So every user of a file shares
//! one instance, found by its path, and works through its own connection to it.
use anyhow::{anyhow, bail, Result};
use duckdb::{AccessMode, Config, Connection, InterruptHandle};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, PoisonError, Weak};
use std::time::{Duration, Instant};
use tokio_util::sync::CancellationToken;

static OPEN: LazyLock<Mutex<HashMap<PathBuf, Weak<DuckDbDatabase>>>> = LazyLock::new(Mutex::default);

/// A panic in one query must not make every later one fail.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

pub struct DuckDbDatabase {
    path: PathBuf,
    file: Option<super::tab_session::FileId>,
    pub read_only: bool,
    root: Mutex<Option<Connection>>,
}

impl DuckDbDatabase {
    /// Safe mode opens the file read-only and cuts SQL off from every other file.
    pub async fn open(path: &str, read_only: bool) -> Result<Arc<Self>> {
        let path = PathBuf::from(path);
        tokio::task::spawn_blocking(move || Self::open_blocking(&path, read_only)).await?
    }

    fn open_blocking(path: &Path, read_only: bool) -> Result<Arc<Self>> {
        if !path.is_file() {
            bail!("DuckDB file does not exist: {}", path.display());
        }
        let path = path.canonicalize()?;
        let waiting = Instant::now();
        loop {
            let mut open = lock(&OPEN);
            let Some(entry) = open.get(&path) else {
                let mode = if read_only { AccessMode::ReadOnly } else { AccessMode::ReadWrite };
                let config = Config::default()
                    .access_mode(mode)?
                    .enable_external_access(!read_only)?
                    // Otherwise a query can download and run code without being asked to.
                    .enable_autoload_extension(false)?
                    .with("autoinstall_known_extensions", "false")?;
                let root = Connection::open_with_flags(&path, config)?;
                let database = Arc::new(Self {
                    file: super::tab_session::file_id(&path),
                    path: path.clone(),
                    read_only,
                    root: Mutex::new(Some(root)),
                });
                open.insert(path, Arc::downgrade(&database));
                return Ok(database);
            };
            let shared = entry.upgrade();
            // Letting go of `shared` can close the file, which needs this lock.
            drop(open);
            match shared {
                Some(database) if database.read_only == read_only => return Ok(database),
                Some(_) => bail!(
                    "Another connection has this DuckDB file open with a different write protection setting. Disconnect it first."
                ),
                // Its last user is just closing it.
                None if waiting.elapsed() < Duration::from_secs(10) => {
                    std::thread::sleep(Duration::from_millis(10));
                }
                None => bail!("This DuckDB file is still being closed. Try again in a moment."),
            }
        }
    }

    pub fn is_open(path: &str) -> bool {
        Path::new(path).canonicalize().is_ok_and(|path| lock(&OPEN).contains_key(&path))
    }

    /// False when another program replaced the file. Changes would then go to the deleted one.
    pub fn is_current(&self) -> bool {
        super::tab_session::file_id(&self.path) == self.file
    }

    pub fn session(self: &Arc<Self>) -> Result<Arc<DuckDbSession>> {
        if !self.is_current() {
            bail!("The DuckDB file was replaced or deleted by another program. Disconnect and connect again.");
        }
        let root = lock(&self.root);
        let connection = root.as_ref().ok_or_else(|| anyhow!("The DuckDB file is closed"))?.try_clone()?;
        Ok(Arc::new(DuckDbSession {
            interrupt: connection.interrupt_handle(),
            connection: Mutex::new(connection),
            database: self.clone(),
        }))
    }

    /// Runs work on a connection of its own.
    pub async fn run<T: Send + 'static>(
        self: &Arc<Self>,
        work: impl FnOnce(&Connection) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        self.session()?.run(work).await
    }
}

impl Drop for DuckDbDatabase {
    fn drop(&mut self) {
        // Nobody may open the file again before this instance has let go of it.
        let mut open = lock(&OPEN);
        drop(lock(&self.root).take());
        open.remove(&self.path);
    }
}

/// One connection. Transactions and temporary tables belong to it.
pub struct DuckDbSession {
    // Dropped before `database`, so that the file is closed when the registry says it is.
    connection: Mutex<Connection>,
    interrupt: Arc<InterruptHandle>,
    pub database: Arc<DuckDbDatabase>,
}

/// Stops the work when nobody waits for it any more.
struct StopOnDrop {
    interrupt: Arc<InterruptHandle>,
    finished: Arc<AtomicBool>,
}

impl Drop for StopOnDrop {
    fn drop(&mut self) {
        if !self.finished.load(Ordering::Acquire) {
            self.interrupt.interrupt();
        }
    }
}

impl DuckDbSession {
    pub async fn run<T: Send + 'static>(
        self: &Arc<Self>,
        work: impl FnOnce(&Connection) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        let result = self.run_until(&CancellationToken::new(), work).await?;
        result.ok_or_else(|| anyhow!("The query was cancelled"))
    }

    /// Returns `None` after a cancellation, once the work has really stopped.
    pub async fn run_until<T: Send + 'static>(
        self: &Arc<Self>,
        token: &CancellationToken,
        work: impl FnOnce(&Connection) -> Result<T> + Send + 'static,
    ) -> Result<Option<T>> {
        let session = self.clone();
        let finished = Arc::new(AtomicBool::new(false));
        let done = finished.clone();
        let cancelled = token.clone();
        let mut task = tokio::task::spawn_blocking(move || {
            let result = if cancelled.is_cancelled() {
                Err(anyhow!("The query was cancelled"))
            } else {
                work(&lock(&session.connection))
            };
            done.store(true, Ordering::Release);
            // The last user of a file closes it, which can take a while, so do it here.
            drop(session);
            result
        });
        let _stop = StopOnDrop { interrupt: self.interrupt.clone(), finished };
        tokio::select! {
            biased;
            result = &mut task => return result?.map(Some),
            _ = token.cancelled() => {}
        }
        // An interrupt between two statements is forgotten, so repeat it.
        loop {
            self.interrupt.interrupt();
            tokio::select! {
                _ = &mut task => return Ok(None),
                _ = tokio::time::sleep(Duration::from_millis(50)) => {}
            }
        }
    }
}
