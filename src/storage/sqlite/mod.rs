//! Modular SQLite WAL + FTS5 storage layer with a dedicated writer and
//! concurrent read-only WAL reader pool (CQRS-light split, zero lock panics).

mod chats;
mod contacts_lid;
mod extras;
mod intelligence;
mod messages;
mod outbox;
mod schema;
pub mod search;
mod session_inspector;
mod types;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use rusqlite::{Connection, OpenFlags};

use crate::domain::security::{enforce_private_dir, enforce_private_file};
use crate::error::{AppError, AppResult};

pub use crate::domain::text::{normalize_for_search, truncate_content_around_query};
pub use outbox::EnqueueScheduledMessage;
pub use types::{
    ChatStatePatch, StoredEvent, StoredPoll, StoredPollVote, UpsertChat, UpsertContact,
    UpsertMessage, VaultChatRow, VaultContactRow, VaultLidRow, VaultMessageRow, VaultPayload,
};

/// High-performance SQLite WAL store with a dedicated writer connection and
/// a bounded pool of `SQLITE_OPEN_READ_ONLY` WAL reader connections for
/// lock-free concurrent queries.
#[derive(Clone)]
pub struct SqliteMessageStore {
    writer: Arc<Mutex<Connection>>,
    readers: Arc<Vec<Mutex<Connection>>>,
    next_reader: Arc<AtomicUsize>,
    store_dir: Option<PathBuf>,
}

impl SqliteMessageStore {
    /// Opens (or creates) a WAL-enabled SQLite database at `path` with strict `0700`/`0600` perms,
    /// initialized with a dedicated writer and a pool of concurrent read-only WAL readers.
    pub fn open(path: &Path) -> AppResult<Self> {
        if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
            enforce_private_dir(parent)?;
        }

        let mut writer = Connection::open(path)?;
        writer.execute_batch(
            r#"
            PRAGMA journal_mode = WAL;
            PRAGMA synchronous = NORMAL;
            PRAGMA foreign_keys = ON;
            PRAGMA busy_timeout = 5000;
            PRAGMA cache_size = -16000;
            PRAGMA temp_store = MEMORY;
            "#,
        )?;

        Self::init_schema(&mut writer)?;
        enforce_private_file(path)?;

        let store_dir = if path.as_os_str() == ":memory:" {
            None
        } else {
            path.parent()
                .filter(|p| !p.as_os_str().is_empty())
                .map(Path::to_path_buf)
        };
        let readers = Self::open_reader_pool(path);
        Ok(Self {
            writer: Arc::new(Mutex::new(writer)),
            readers: Arc::new(readers),
            next_reader: Arc::new(AtomicUsize::new(0)),
            store_dir,
        })
    }

    /// Returns the parent directory owning this SQLite store when backed by a filesystem path.
    pub fn store_dir(&self) -> Option<&Path> {
        self.store_dir.as_deref()
    }

    fn open_reader_pool(path: &Path) -> Vec<Mutex<Connection>> {
        if path.as_os_str() == ":memory:" {
            return Vec::new();
        }
        let pool_size = std::thread::available_parallelism()
            .map(|n| n.get().clamp(2, 6))
            .unwrap_or(4);
        let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
        let mut readers = Vec::with_capacity(pool_size);
        for _ in 0..pool_size {
            if let Ok(conn) = Connection::open_with_flags(path, flags) {
                let pragma_ok = conn
                    .execute_batch(
                        r#"
                        PRAGMA query_only = ON;
                        PRAGMA busy_timeout = 5000;
                        PRAGMA cache_size = -16000;
                        PRAGMA temp_store = MEMORY;
                        "#,
                    )
                    .is_ok();
                if pragma_ok {
                    readers.push(Mutex::new(conn));
                }
            }
        }
        readers
    }

    /// Acquires a read-only WAL connection from the reader pool using idle-first
    /// probing (`try_lock`) with round-robin fallback. Never panics on poison.
    pub(super) fn read_conn(&self) -> AppResult<MutexGuard<'_, Connection>> {
        let len = self.readers.len();
        if len == 0 {
            return self.write_conn();
        }
        let start = self.next_reader.fetch_add(1, Ordering::Relaxed) % len;
        for offset in 0..len {
            let slot = (start + offset) % len;
            match self.readers[slot].try_lock() {
                Ok(guard) => return Ok(guard),
                Err(std::sync::TryLockError::WouldBlock) => continue,
                Err(std::sync::TryLockError::Poisoned(_)) => {
                    return Err(AppError::Storage("sqlite reader lock poisoned".to_string()));
                }
            }
        }
        self.readers[start]
            .lock()
            .map_err(|_| AppError::Storage("sqlite reader lock poisoned".to_string()))
    }

    /// Acquires the dedicated writer connection. Never panics on poison.
    pub(super) fn write_conn(&self) -> AppResult<MutexGuard<'_, Connection>> {
        self.writer
            .lock()
            .map_err(|_| AppError::Storage("sqlite writer lock poisoned".to_string()))
    }

    /// Runs a read-only closure on Tokio's blocking thread pool so heavy FTS5 or
    /// aggregation queries never stall async runtime worker threads.
    pub async fn read_async<F, T>(&self, f: F) -> AppResult<T>
    where
        F: FnOnce(&SqliteMessageStore) -> AppResult<T> + Send + 'static,
        T: Send + 'static,
    {
        let store = self.clone();
        tokio::task::spawn_blocking(move || f(&store))
            .await
            .map_err(|e| AppError::Storage(format!("sqlite blocking read task failed: {e}")))?
    }

    /// Runs a write closure on Tokio's blocking thread pool.
    pub async fn write_async<F, T>(&self, f: F) -> AppResult<T>
    where
        F: FnOnce(&SqliteMessageStore) -> AppResult<T> + Send + 'static,
        T: Send + 'static,
    {
        let store = self.clone();
        tokio::task::spawn_blocking(move || f(&store))
            .await
            .map_err(|e| AppError::Storage(format!("sqlite blocking write task failed: {e}")))?
    }
}
