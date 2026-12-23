//! Types shared by the window and its parts.

use crate::platform::drives::Drive;
use crate::platform::scan::{Method, Outcome};
use crate::platform::update::Release;
use spaceviewer_core::category::Category;
use spaceviewer_core::gist::Gist;
use spaceviewer_core::search::Matches;
use spaceviewer_core::stats::ExtensionTotal;
use spaceviewer_core::tree::flags;
use spaceviewer_core::walk::{Progress, ScanError};
use spaceviewer_core::{NodeId, SizeMetric, Tree, format};
use std::rc::Rc;
use std::sync::atomic::AtomicU64;
use std::sync::{Arc, PoisonError, RwLock, RwLockReadGuard, RwLockWriteGuard};
use std::time::{Duration, Instant};

/// Read by the window and by background analysis; written only on the UI thread.
pub type SharedTree = Arc<RwLock<Tree>>;

pub fn read(tree: &SharedTree) -> RwLockReadGuard<'_, Tree> {
    tree.read().unwrap_or_else(PoisonError::into_inner)
}

pub fn write(tree: &SharedTree) -> RwLockWriteGuard<'_, Tree> {
    tree.write().unwrap_or_else(PoisonError::into_inner)
}

/// One finished scan.
pub struct Document {
    pub id: u64,
    pub path: String,
    pub tree: SharedTree,
    pub method: Method,
    pub elapsed: Duration,
    pub denied: u64,
    /// Total and free bytes when the scan covers a whole volume.
    pub volume: Option<(u64, u64)>,
    /// Whether the files are on another computer.
    pub remote: bool,
}

impl Document {
    pub fn new(id: u64, path: String, outcome: Outcome) -> Self {
        Self {
            id,
            path,
            tree: Arc::new(RwLock::new(outcome.tree)),
            method: outcome.method,
            elapsed: outcome.elapsed,
            denied: outcome.denied,
            volume: outcome.volume,
            remote: outcome.remote,
        }
    }
}

pub enum Target {
    /// Open the result as a new document, zoomed to this path if it still exists.
    Replace { restore: Option<String> },
    /// Replace the contents of one folder in the current document.
    Folder { document: u64, node: NodeId },
}

/// A scan in progress.
pub struct Job {
    pub id: u64,
    pub path: String,
    pub progress: Arc<Progress>,
    pub started: Instant,
    /// Bytes in use on the volume when scanning all of it, otherwise zero.
    pub expected: Arc<AtomicU64>,
    pub target: Target,
}

pub struct Scanned {
    pub job: u64,
    pub path: String,
    pub result: Result<Outcome, ScanError>,
}

/// Results of the background pass over the current view.
#[derive(Default)]
pub struct Analysis {
    /// Only if the tree has changed since the last one.
    pub gist: Option<Gist>,
    pub gist_of: (u64, SizeMetric),
    pub request: u64,
    pub largest: Vec<NodeId>,
    pub types: Vec<ExtensionTotal>,
    pub matches: Option<Matches>,
}

#[derive(Clone, Debug)]
pub struct Notice {
    pub severity: windows_reactor::InfoBarSeverity,
    pub title: String,
    pub message: String,
    pub action: Option<NoticeAction>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum NoticeAction {
    Elevate,
}

/// What is known about newer versions of this program.
#[derive(Clone, Debug, Default)]
pub enum Update {
    #[default]
    Unknown,
    Checking,
    /// There is none.
    Current,
    Available(Release),
    Downloading(Release),
    Failed(String),
}

#[derive(Clone, Debug)]
pub struct Doomed {
    pub document: u64,
    pub path: String,
    pub name: String,
    pub summary: String,
    pub permanent: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Tab {
    #[default]
    Contents,
    Largest,
    Types,
}

impl Tab {
    pub const ALL: [Self; 3] = [Self::Contents, Self::Largest, Self::Types];

    pub fn key(self) -> &'static str {
        match self {
            Self::Contents => "contents",
            Self::Largest => "largest",
            Self::Types => "types",
        }
    }

    pub fn label(self, filtered: bool) -> &'static str {
        match self {
            Self::Contents => "Contents",
            Self::Largest if filtered => "Matches",
            Self::Largest => "Largest files",
            Self::Types => "Types",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Zoom,
    Open,
    Reveal,
    CopyPath,
    Properties,
    Rescan,
    Recycle,
    Delete,
}

impl Action {
    const ALL: [(Self, &'static str); 8] = [
        (Self::Zoom, "zoom"),
        (Self::Open, "open"),
        (Self::Reveal, "reveal"),
        (Self::CopyPath, "copy-path"),
        (Self::Properties, "properties"),
        (Self::Rescan, "rescan"),
        (Self::Recycle, "recycle"),
        (Self::Delete, "delete"),
    ];

    pub fn key(self) -> &'static str {
        Self::ALL
            .iter()
            .find(|(action, _)| *action == self)
            .map_or("", |(_, key)| key)
    }

    pub fn from_key(key: &str) -> Option<Self> {
        Self::ALL
            .iter()
            .find(|(_, name)| *name == key)
            .map(|(action, _)| *action)
    }
}

/// Drives as last listed; `None` while the first listing runs.
pub type Drives = Option<Rc<Vec<Drive>>>;

pub fn plural(count: u64, one: &str, many: &str) -> String {
    format!(
        "{} {}",
        format::count(count),
        if count == 1 { one } else { many }
    )
}

/// One line saying what a node is: file kind, or how much a folder holds.
pub fn describe_kind(tree: &Tree, node: NodeId) -> String {
    let has = |flag| tree.has_flag(node, flag);
    if has(flags::REPARSE) {
        return "Link to another location, not followed".into();
    }
    if has(flags::HARDLINK) {
        return "Another name for a file counted elsewhere".into();
    }
    if tree.is_dir(node) {
        return format!(
            "{}, {}",
            plural(tree.file_count(node).into(), "file", "files"),
            plural(tree.dir_count(node).into(), "folder", "folders")
        );
    }
    let extension = tree.extension(node);
    let label = Category::of_extension(extension).label();
    let mut text = if extension.is_empty() {
        label.to_owned()
    } else {
        format!("{label} (.{extension})")
    };
    if has(flags::CLOUD) {
        text.push_str(", online only");
    }
    if has(flags::COMPRESSED) {
        text.push_str(", compressed");
    }
    text
}

/// Keeps the process alive until work that must not stop halfway is done.
pub mod work {
    use std::sync::{Condvar, Mutex, PoisonError};

    static RUNNING: Mutex<usize> = Mutex::new(0);
    static FINISHED: Condvar = Condvar::new();

    pub struct Work(());

    pub fn begin() -> Work {
        *RUNNING.lock().unwrap_or_else(PoisonError::into_inner) += 1;
        Work(())
    }

    impl Drop for Work {
        fn drop(&mut self) {
            *RUNNING.lock().unwrap_or_else(PoisonError::into_inner) -= 1;
            FINISHED.notify_all();
        }
    }

    pub fn finish() {
        let running = RUNNING.lock().unwrap_or_else(PoisonError::into_inner);
        drop(FINISHED.wait_while(running, |running| *running > 0));
    }
}
