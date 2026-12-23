//! Multi-threaded directory walker, independent of the operating system API used to list folders.

use crate::tree::{Batch, Tree};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

/// Live counters shared with the user interface.
#[derive(Debug, Default)]
pub struct Progress {
    pub files: AtomicU64,
    pub folders: AtomicU64,
    /// Allocated bytes found so far.
    pub bytes: AtomicU64,
    /// Folders that could not be read.
    pub denied: AtomicU64,
    /// Completion in 1/1000 when the scanner knows it (MFT scans); zero otherwise.
    pub permille: AtomicU64,
    cancelled: AtomicBool,
    current: Mutex<String>,
}

impl Progress {
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Relaxed);
    }
    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Relaxed)
    }
    /// Updates the displayed path if no one else is using it; never blocks the scan.
    pub fn set_current(&self, path: &str) {
        if let Ok(mut current) = self.current.try_lock() {
            current.clear();
            current.push_str(path);
        }
    }
    pub fn current(&self) -> String {
        self.current
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }
}

#[derive(Debug)]
pub enum ScanError {
    Cancelled,
    /// The starting folder or volume could not be opened or read.
    Root(std::io::Error),
    /// The volume or its on-disk structures are not something this reader supports.
    Unsupported(String),
}

impl std::fmt::Display for ScanError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Cancelled => f.write_str("The scan was cancelled."),
            Self::Root(error) => write!(f, "{error}"),
            Self::Unsupported(reason) => f.write_str(reason),
        }
    }
}

impl std::error::Error for ScanError {}

/// Lists one folder at a time. Each worker thread owns its own lister, so implementations can
/// keep reusable buffers.
pub trait Lister: Send {
    /// Appends the children of `path` to `batch`, without `.` and `..`, and pushes one file
    /// identifier per child onto `ids` (zero when unknown or not worth de-duplicating).
    ///
    /// Reparse points that lead elsewhere (links, junctions, mount points) must carry
    /// [`crate::tree::flags::REPARSE`]; the walker never descends into them.
    ///
    /// On error, entries already appended are kept and the folder is marked as denied.
    fn list(&mut self, path: &str, batch: &mut Batch, ids: &mut Vec<u64>) -> std::io::Result<()>;
}

/// Walks everything below `root` with `threads` workers.
///
/// Files that appear under several names (equal non-zero ids) are counted once.
pub fn walk<L: Lister>(
    _root: &str,
    _threads: usize,
    _progress: &Progress,
    _make_lister: impl Fn() -> L + Sync,
) -> Result<Tree, ScanError> {
    todo!()
}
