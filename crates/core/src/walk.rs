//! Multi-threaded directory walker, independent of the operating system API used to list folders.

use crate::tree::{Batch, NodeId, SizeMetric, Tree, flags};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};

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
///
/// Cancelling takes effect between folders; a lister that may spend long in a single folder
/// should watch for cancellation itself and return any error.
pub fn walk<L: Lister>(
    root: &str,
    threads: usize,
    progress: &Progress,
    make_lister: impl Fn() -> L + Sync,
) -> Result<Tree, ScanError> {
    let queue = Queue::default();
    let mut found = Findings::default();
    let mut lister = guard(&make_lister)?;
    if progress.is_cancelled() {
        return Err(ScanError::Cancelled);
    }
    let mut listing = Listing::new(0);
    let listed = guard(|| lister.list(root, &mut listing.batch, &mut listing.ids))?;
    if progress.is_cancelled() {
        return Err(ScanError::Cancelled);
    }
    listed.map_err(ScanError::Root)?;
    let children = found.file(&queue, root, listing, progress);
    queue.lock().waiting.extend(children);

    let work = |lister: L, found: &mut Findings| {
        if guard(|| work(&queue, lister, found, progress)).is_err() {
            queue.stop(Stop::Panicked);
        }
    };
    std::thread::scope(|scope| {
        let helpers: Vec<_> = (1..if queue.is_done() { 1 } else { threads })
            .map_while(|_| {
                let run = || {
                    let mut found = Findings::default();
                    match guard(&make_lister) {
                        Ok(lister) => work(lister, &mut found),
                        Err(_) => queue.stop(Stop::Panicked),
                    }
                    found
                };
                // Too few threads is no reason to fail: this thread alone can finish the job.
                std::thread::Builder::new().spawn_scoped(scope, run).ok()
            })
            .collect();
        work(lister, &mut found);
        for helper in helpers {
            match helper.join() {
                Ok(more) => found.merge(more),
                Err(_) => queue.stop(Stop::Panicked),
            }
        }
    });

    match queue.lock().stop {
        Some(Stop::Panicked) => return Err(internal_error()),
        Some(Stop::TooLarge) => {
            return Err(ScanError::Unsupported(
                "There are too many files to show at once. Choose a smaller folder.".into(),
            ));
        }
        Some(Stop::Cancelled) => return Err(ScanError::Cancelled),
        None if progress.is_cancelled() => return Err(ScanError::Cancelled),
        None => {}
    }
    let batches = found.into_batches();
    if progress.is_cancelled() {
        return Err(ScanError::Cancelled);
    }
    let tree = Tree::from_batches(root, flags::DIR, batches);
    // Extra hard links were still included while the scan was running.
    progress.bytes.store(
        tree.size(NodeId::ROOT, SizeMetric::Allocated),
        Ordering::Relaxed,
    );
    Ok(tree)
}

fn internal_error() -> ScanError {
    ScanError::Unsupported("The scan stopped because of an internal error.".into())
}

/// Runs lister code, turning a panic into an error so that no worker waits for a dead one.
fn guard<T>(run: impl FnOnce() -> T) -> Result<T, ScanError> {
    catch_unwind(AssertUnwindSafe(run)).map_err(|_| internal_error())
}

fn work<L: Lister>(queue: &Queue, mut lister: L, found: &mut Findings, progress: &Progress) {
    let mut path = String::new();
    let mut next = queue.first(&mut path);
    while let Some(id) = next {
        if progress.is_cancelled() {
            return queue.stop(Stop::Cancelled);
        }
        progress.set_current(&path);
        let mut listing = Listing::new(id);
        if lister
            .list(&path, &mut listing.batch, &mut listing.ids)
            .is_err()
        {
            found.denied.push(id);
            progress.denied.fetch_add(1, Ordering::Relaxed);
        }
        let children = found.file(queue, &path, listing, progress);
        next = queue.next(children, &mut path);
    }
}

struct Listing {
    batch: Batch,
    ids: Vec<u64>,
}

impl Listing {
    fn new(parent: u32) -> Self {
        Self {
            batch: Batch::new(parent),
            ids: Vec::new(),
        }
    }
}

/// What one worker has collected.
#[derive(Default)]
struct Findings {
    batches: Vec<Batch>,
    /// File identifier and node id of every file that might have further names.
    files: Vec<(u64, u32)>,
    /// Folders whose entry, in the batch of their parent, still has to be marked.
    denied: Vec<u32>,
}

impl Findings {
    /// Assigns node ids to the children of `path`, counts and keeps them, and returns the
    /// folders among them that are to be visited.
    fn file(
        &mut self,
        queue: &Queue,
        path: &str,
        listing: Listing,
        progress: &Progress,
    ) -> Option<Folders> {
        let Listing { mut batch, ids } = listing;
        if batch.is_empty() {
            return None;
        }
        let name_bytes = (0..batch.len()).map(|index| batch.name(index).len()).sum();
        let Some(first_id) = queue.allocate(batch.len(), name_bytes) else {
            queue.stop(Stop::TooLarge);
            return None;
        };
        batch.first_id = first_id;

        let mut folders = Folders::default();
        let (mut dirs, mut denied) = (0, 0);
        for index in 0..batch.len() {
            let id = first_id + index as u32;
            let mut flags = batch.flags(index);
            if flags & flags::DIR == 0 {
                if let Some(&file) = ids.get(index).filter(|&&file| file != 0) {
                    self.files.push((file, id));
                }
                continue;
            }
            dirs += 1;
            if flags & flags::REPARSE != 0 {
                continue;
            }
            if flags & flags::LOSSY_NAME != 0 {
                // Its path would name nothing, or worse, something else.
                batch.mark(index, flags::DENIED);
                flags |= flags::DENIED;
            }
            if flags & flags::DENIED != 0 {
                denied += 1;
            } else {
                folders.push(id, batch.name(index));
            }
        }

        // The copy that is kept has no spare capacity; the original yields the sum.
        self.batches.push(batch.clone());
        let files = batch.len() as u64 - dirs;
        (batch.parent, batch.first_id) = (0, 1);
        let total = Tree::from_batches("", flags::DIR, vec![batch]);
        progress.bytes.fetch_add(
            total.size(NodeId::ROOT, SizeMetric::Allocated),
            Ordering::Relaxed,
        );
        progress.files.fetch_add(files, Ordering::Relaxed);
        progress.folders.fetch_add(dirs, Ordering::Relaxed);
        progress.denied.fetch_add(denied, Ordering::Relaxed);

        (!folders.entries.is_empty()).then(|| {
            folders.names.shrink_to_fit();
            folders.entries.shrink_to_fit();
            folders.parent = path.into();
            folders
        })
    }

    fn merge(&mut self, mut other: Self) {
        self.batches.append(&mut other.batches);
        self.files.append(&mut other.files);
        self.denied.append(&mut other.denied);
    }

    /// Applies the marks that only the complete picture allows.
    fn into_batches(self) -> Vec<Batch> {
        let Self {
            mut batches,
            mut files,
            denied,
        } = self;
        batches.sort_unstable_by_key(|batch| batch.first_id);
        let locate = |batches: &[Batch], id: u32| {
            let batch = batches.partition_point(|batch| batch.first_id <= id) - 1;
            (batch, (id - batches[batch].first_id) as usize)
        };
        // Never the root, which has no entry: its failure ends the scan.
        for id in denied {
            let (batch, index) = locate(&batches, id);
            batches[batch].mark(index, flags::DENIED);
        }
        files.sort_unstable();
        for pair in files.windows(2) {
            if pair[0].0 == pair[1].0 {
                let (batch, index) = locate(&batches, pair[1].1);
                batches[batch].mark_hard_link(index);
            }
        }
        batches
    }
}

/// Sibling folders waiting to be visited. They share their parent path and one string of names.
#[derive(Default)]
struct Folders {
    parent: Box<str>,
    names: String,
    /// Node id and start of the name, which extends to the end of `names` for the last entry.
    entries: Vec<(u32, u32)>,
}

impl Folders {
    fn push(&mut self, id: u32, name: &str) {
        // Cannot truncate: `Batch` limits the names of one folder to 4 GiB.
        self.entries.push((id, self.names.len() as u32));
        self.names.push_str(name);
    }

    fn pop(&mut self, path: &mut String) -> Option<u32> {
        let (id, start) = self.entries.pop()?;
        path.clear();
        path.push_str(&self.parent);
        if !path.ends_with(std::path::is_separator) {
            path.push(std::path::MAIN_SEPARATOR);
        }
        path.push_str(&self.names[start as usize..]);
        self.names.truncate(start as usize);
        Some(id)
    }
}

#[derive(Clone, Copy)]
enum Stop {
    Cancelled,
    Panicked,
    TooLarge,
}

/// Folders still to visit. Last in, first out keeps it short: it holds the unvisited siblings
/// along a few branches rather than a whole level of the hierarchy.
#[derive(Default)]
struct Queue {
    state: Mutex<State>,
    changed: Condvar,
}

#[derive(Default)]
struct State {
    waiting: Vec<Folders>,
    /// Workers that may still add folders.
    busy: usize,
    idle: usize,
    /// Nodes numbered so far, not counting the root.
    nodes: u32,
    name_bytes: u32,
    stop: Option<Stop>,
}

impl State {
    fn pop(&mut self, path: &mut String) -> Option<u32> {
        let last = self.waiting.last_mut()?;
        let id = last.pop(path);
        if last.entries.is_empty() {
            self.waiting.pop();
        }
        id
    }
}

impl Queue {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Reserves consecutive node ids, or `None` when a [`Tree`] could not hold them.
    fn allocate(&self, nodes: usize, name_bytes: usize) -> Option<u32> {
        let mut state = self.lock();
        // `Tree` also counts the root, hence the strict limit.
        let total = state
            .nodes
            .checked_add(u32::try_from(nodes).ok()?)
            .filter(|&total| total < u32::MAX)?;
        state.name_bytes = state
            .name_bytes
            .checked_add(u32::try_from(name_bytes).ok()?)?;
        let first = state.nodes + 1;
        state.nodes = total;
        Some(first)
    }

    fn is_done(&self) -> bool {
        self.lock().waiting.is_empty()
    }

    fn stop(&self, reason: Stop) {
        let mut state = self.lock();
        state.stop.get_or_insert(reason);
        state.waiting.clear();
        drop(state);
        self.changed.notify_all();
    }

    /// Writes the path of a folder to visit into `path` and returns its id, waiting for one if
    /// necessary. `None` means that the walk is over.
    fn first(&self, path: &mut String) -> Option<u32> {
        self.take(self.lock(), path)
    }

    /// Like [`Self::first`] for a worker that has just finished a folder with these children.
    fn next(&self, children: Option<Folders>, path: &mut String) -> Option<u32> {
        let mut state = self.lock();
        state.busy -= 1;
        if state.stop.is_none()
            && let Some(children) = children
        {
            // This worker takes one of them itself.
            let wake = state.idle.min(children.entries.len() - 1);
            state.waiting.push(children);
            for _ in 0..wake {
                self.changed.notify_one();
            }
        }
        self.take(state, path)
    }

    fn take(&self, mut state: MutexGuard<'_, State>, path: &mut String) -> Option<u32> {
        loop {
            if state.stop.is_some() {
                return None;
            }
            if let Some(id) = state.pop(path) {
                state.busy += 1;
                return Some(id);
            }
            if state.busy == 0 {
                self.changed.notify_all();
                return None;
            }
            state.idle += 1;
            state = self
                .changed
                .wait(state)
                .unwrap_or_else(PoisonError::into_inner);
            state.idle -= 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::{BTreeMap, BTreeSet};
    use std::io;
    use std::path::MAIN_SEPARATOR;
    use std::time::{Duration, Instant};

    const DIR: u16 = flags::DIR;
    const SEP: char = MAIN_SEPARATOR;

    /// Lists folders from a function of the path.
    struct Fake<F>(F);

    impl<F> Lister for Fake<F>
    where
        F: Fn(&str, &mut Batch, &mut Vec<u64>) -> io::Result<()> + Send,
    {
        fn list(&mut self, path: &str, batch: &mut Batch, ids: &mut Vec<u64>) -> io::Result<()> {
            (self.0)(path, batch, ids)
        }
    }

    fn fake<F>(threads: usize, progress: &Progress, list: F) -> Result<Tree, ScanError>
    where
        F: Fn(&str, &mut Batch, &mut Vec<u64>) -> io::Result<()> + Send + Sync,
    {
        walk("R", threads, progress, || Fake(&list))
    }

    fn denied() -> io::Error {
        io::ErrorKind::PermissionDenied.into()
    }

    fn total(tree: &Tree) -> u64 {
        tree.size(NodeId::ROOT, SizeMetric::Allocated)
    }

    fn count(counter: &AtomicU64) -> u64 {
        counter.load(Ordering::Relaxed)
    }

    /// Everything that must not depend on scheduling.
    fn summary(tree: &Tree) -> BTreeSet<(String, u16, u64, u32, u32)> {
        tree.descendants(NodeId::ROOT)
            .map(|id| {
                (
                    tree.path(id),
                    tree.flags(id),
                    tree.size(id, SizeMetric::Allocated),
                    tree.file_count(id),
                    tree.dir_count(id),
                )
            })
            .collect()
    }

    fn check_progress(tree: &Tree, progress: &Progress) {
        let root = NodeId::ROOT;
        assert_eq!(count(&progress.files), u64::from(tree.file_count(root)));
        assert_eq!(count(&progress.folders), u64::from(tree.dir_count(root)));
        assert_eq!(count(&progress.bytes), total(tree));
        let denied = tree
            .descendants(root)
            .filter(|&id| tree.has_flag(id, flags::DENIED))
            .count();
        assert_eq!(count(&progress.denied), denied as u64);
    }

    #[test]
    fn handles_huge_fan_out() {
        let list = |path: &str, batch: &mut Batch, _: &mut Vec<u64>| {
            if path == "R" {
                for index in 0..50_000 {
                    batch.push(&format!("d{index}"), DIR, 0, 0, 0);
                }
            } else {
                batch.push("a", 0, 4096, 1, 7);
                batch.push("b", 0, 4096, 2, 7);
            }
            Ok(())
        };
        let [single, parallel] = [1, 8].map(|threads| {
            let progress = Progress::default();
            let tree = fake(threads, &progress, list).unwrap();
            check_progress(&tree, &progress);
            assert_eq!(tree.len(), 150_001);
            assert_eq!(total(&tree), 50_000 * 8192);
            summary(&tree)
        });
        assert_eq!(single, parallel);
    }

    #[test]
    fn handles_deep_chains() {
        let list = |path: &str, batch: &mut Batch, _: &mut Vec<u64>| {
            batch.push("file", 0, 1, 1, 0);
            if path.matches(SEP).count() < 5000 {
                batch.push("deep", DIR, 0, 0, 0);
            }
            Ok(())
        };
        for threads in [1, 8] {
            let progress = Progress::default();
            let tree = fake(threads, &progress, list).unwrap();
            assert_eq!(tree.dir_count(NodeId::ROOT), 5000);
            assert_eq!(total(&tree), 5001);
            check_progress(&tree, &progress);
        }
    }

    #[test]
    fn visits_each_folder_once_and_never_follows_links() {
        let visited = Mutex::new(BTreeMap::<String, u32>::new());
        let list = |path: &str, batch: &mut Batch, _: &mut Vec<u64>| {
            *visited.lock().unwrap().entry(path.into()).or_default() += 1;
            if path.matches(SEP).count() < 3 {
                for name in ["a", "b", "c"] {
                    batch.push(name, DIR, 0, 0, 0);
                }
                batch.push("link", DIR | flags::REPARSE, 0, 0, 0);
                batch.push("lossy\u{fffd}", DIR | flags::LOSSY_NAME, 0, 0, 0);
                batch.push("known", DIR | flags::DENIED, 0, 0, 0);
            }
            Ok(())
        };
        let progress = Progress::default();
        let tree = fake(8, &progress, list).unwrap();
        check_progress(&tree, &progress);
        assert_eq!(count(&progress.denied), 2 * (1 + 3 + 9));
        for id in tree.descendants(NodeId::ROOT) {
            let name = tree.name(id);
            let refused = name.starts_with("lossy") || name == "known";
            assert_eq!(tree.has_flag(id, flags::DENIED), refused, "{name}");
        }
        let visited = visited.into_inner().unwrap();
        assert_eq!(visited.len(), 1 + 3 + 9 + 27);
        assert!(visited.values().all(|&times| times == 1));
        assert!(visited.contains_key(&format!("R{SEP}a{SEP}b{SEP}c")));
    }

    #[test]
    fn does_not_double_the_separator_of_a_root() {
        let root = format!("X:{SEP}");
        let list = |path: &str, batch: &mut Batch, _: &mut Vec<u64>| {
            if path == root {
                batch.push("sub", DIR, 0, 0, 0);
            } else {
                assert_eq!(path, format!("X:{SEP}sub"));
            }
            Ok(())
        };
        let progress = Progress::default();
        walk(&root, 2, &progress, || Fake(list)).unwrap();
        assert_eq!(count(&progress.denied), 0);
    }

    #[test]
    fn keeps_what_was_read_before_an_error() {
        let list = |path: &str, batch: &mut Batch, _: &mut Vec<u64>| {
            if path == "R" {
                batch.push("good", DIR, 0, 0, 0);
                batch.push("half", DIR, 0, 0, 0);
                batch.push("none", DIR, 0, 0, 0);
                return Ok(());
            }
            if !path.ends_with("none") {
                batch.push("file", 0, 10, 10, 0);
            }
            if path.ends_with("good") {
                Ok(())
            } else {
                Err(denied())
            }
        };
        let [single, parallel] = [1, 8].map(|threads| {
            let progress = Progress::default();
            let tree = fake(threads, &progress, list).unwrap();
            check_progress(&tree, &progress);
            assert_eq!(count(&progress.denied), 2);
            assert_eq!(total(&tree), 20);
            assert!(!tree.has_flag(tree.find("R/good").unwrap(), flags::DENIED));
            assert!(tree.has_flag(tree.find("R/half").unwrap(), flags::DENIED));
            assert!(tree.has_flag(tree.find("R/none").unwrap(), flags::DENIED));
            summary(&tree)
        });
        assert_eq!(single, parallel);
    }

    #[test]
    fn reports_an_unreadable_root() {
        let result = fake(8, &Progress::default(), |_, _, _| Err(denied()));
        assert!(
            matches!(result, Err(ScanError::Root(error)) if error.kind() == io::ErrorKind::PermissionDenied)
        );
    }

    #[test]
    fn accepts_an_empty_root() {
        let tree = fake(0, &Progress::default(), |_, _, _| Ok(())).unwrap();
        assert!(tree.is_empty());
    }

    #[test]
    fn counts_hard_links_once() {
        // Each of 200 folders names the same two files, one unknown file and a private one.
        let list = |path: &str, batch: &mut Batch, ids: &mut Vec<u64>| {
            let folder = path.strip_prefix(&format!("R{SEP}"));
            match folder.and_then(|name| name.parse::<u64>().ok()) {
                None => (0..200).for_each(|index| {
                    batch.push(&index.to_string(), DIR, 0, 0, 0);
                    // Equal folder ids must not matter.
                    ids.push(1);
                }),
                Some(folder) => {
                    for (name, id) in [("x", 1), ("y", 2), ("z", 0), ("own", 1000 + folder)] {
                        batch.push(name, 0, 100, 50, 0);
                        ids.push(id);
                    }
                }
            }
            Ok(())
        };
        for threads in [1, 8] {
            let progress = Progress::default();
            let tree = fake(threads, &progress, list).unwrap();
            assert_eq!(total(&tree), 100 * (2 + 200 + 200));
            assert_eq!(tree.size(NodeId::ROOT, SizeMetric::Logical), 50 * 402);
            let links = tree
                .descendants(NodeId::ROOT)
                .filter(|&id| tree.has_flag(id, flags::HARDLINK))
                .inspect(|&id| assert!(!tree.is_dir(id)))
                .count();
            assert_eq!(links, 2 * 199);
            check_progress(&tree, &progress);
        }
    }

    #[test]
    fn stops_promptly_when_cancelled() {
        // An endless tree.
        let list = |_: &str, batch: &mut Batch, _: &mut Vec<u64>| {
            std::thread::sleep(Duration::from_millis(1));
            for name in ["a", "b", "c"] {
                batch.push(name, DIR, 0, 0, 0);
            }
            Ok(())
        };
        for threads in [1, 8] {
            let progress = Progress::default();
            std::thread::scope(|scope| {
                let scan = scope.spawn(|| fake(threads, &progress, list));
                while count(&progress.folders) < 100 {
                    std::thread::yield_now();
                }
                let start = Instant::now();
                progress.cancel();
                assert!(matches!(scan.join().unwrap(), Err(ScanError::Cancelled)));
                assert!(start.elapsed() < Duration::from_millis(100));
            });
        }
        let progress = Progress::default();
        progress.cancel();
        let result = fake(1, &progress, |_, _, _| Err(denied()));
        assert!(matches!(result, Err(ScanError::Cancelled)));
    }

    #[test]
    fn survives_a_panicking_lister() {
        for culprit in ["R", "R/7", "R/7/3"] {
            let culprit = culprit.replace('/', std::path::MAIN_SEPARATOR_STR);
            for threads in [1, 8] {
                let result = fake(threads, &Progress::default(), |path, batch, _| {
                    // Avoids the panic message of the default hook.
                    if path == culprit {
                        std::panic::resume_unwind(Box::new("lister"));
                    }
                    if path.matches(SEP).count() < 3 {
                        (0..10).for_each(|n| batch.push(&n.to_string(), DIR, 0, 0, 0));
                    }
                    Ok(())
                });
                assert!(matches!(result, Err(ScanError::Unsupported(_))));
            }
        }
    }

    /// A folder below the system's temporary directory, removed at the end.
    #[cfg(unix)]
    struct Temp(std::path::PathBuf);

    #[cfg(unix)]
    impl Temp {
        fn new(name: &str) -> Self {
            let path =
                std::env::temp_dir().join(format!("spaceviewer-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&path);
            std::fs::create_dir_all(&path).unwrap();
            Self(path)
        }
    }

    #[cfg(unix)]
    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[cfg(unix)]
    fn list_real(path: &str, batch: &mut Batch, ids: &mut Vec<u64>) -> io::Result<()> {
        use std::os::unix::fs::MetadataExt;
        for entry in std::fs::read_dir(path)? {
            let entry = entry?;
            let data = entry.metadata()?;
            let (name, mut flags) = match entry.file_name().into_string() {
                Ok(name) => (name, 0),
                Err(name) => (name.to_string_lossy().into_owned(), flags::LOSSY_NAME),
            };
            if data.is_dir() {
                flags |= DIR;
            } else if data.is_symlink() {
                flags |= flags::REPARSE;
            }
            let size = if data.is_file() { data.len() } else { 0 };
            batch.push(&name, flags, size, size, data.mtime() as u32);
            ids.push(if data.nlink() > 1 { data.ino() } else { 0 });
        }
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn walks_a_real_directory() {
        use std::ffi::OsStr;
        use std::os::unix::ffi::OsStrExt;
        use std::os::unix::fs::symlink;
        let temp = Temp::new("walk");
        let root = &temp.0;
        for index in 0..200 {
            let folder = root.join(format!("d{}/e{}", index % 7, index));
            std::fs::create_dir_all(&folder).unwrap();
            std::fs::write(folder.join("naïve 文件.txt"), vec![0; index]).unwrap();
        }
        std::fs::write(root.join("one"), [0; 1000]).unwrap();
        std::fs::hard_link(root.join("one"), root.join("d3/two")).unwrap();
        symlink(root, root.join("d1/loop")).unwrap();
        let odd = root.join(OsStr::from_bytes(b"odd\xff"));
        std::fs::create_dir(&odd).unwrap();
        std::fs::write(odd.join("hidden"), "x").unwrap();

        let path = root.to_str().unwrap();
        for threads in [1, 8] {
            let progress = Progress::default();
            let tree = walk(path, threads, &progress, || Fake(list_real)).unwrap();
            check_progress(&tree, &progress);
            assert_eq!(total(&tree), 1000 + (0..200).sum::<u64>());
            assert_eq!(tree.dir_count(NodeId::ROOT), 208);
            assert_eq!(tree.file_count(NodeId::ROOT), 203);
            assert_eq!(count(&progress.denied), 1);
            let file = tree.find(&format!("{path}/d3/e10/naïve 文件.txt")).unwrap();
            assert_eq!(tree.size(file, SizeMetric::Logical), 10);
            assert!(progress.current().starts_with(path));
        }
        let missing = format!("{path}/missing");
        let result = walk(&missing, 8, &Progress::default(), || Fake(list_real));
        assert!(matches!(result, Err(ScanError::Root(_))));
    }

    /// `cargo test --release -p spaceviewer-core walk_speed -- --ignored --nocapture`
    #[cfg(unix)]
    #[test]
    #[ignore = "benchmark"]
    fn walk_speed() {
        let list = |path: &str, batch: &mut Batch, ids: &mut Vec<u64>| {
            let seed = path.len() as u64;
            if path.matches(SEP).count() < 5 {
                (0..10).for_each(|n| {
                    batch.push(&format!("folder {n}"), DIR, 0, 0, 0);
                    ids.push(0);
                });
            }
            (0..10).for_each(|n| {
                batch.push(&format!("file {n}.txt"), 0, seed * n, n, 0);
                ids.push(std::hash::BuildHasher::hash_one(
                    &std::hash::BuildHasherDefault::<std::hash::DefaultHasher>::default(),
                    (path, n),
                ));
            });
            Ok(())
        };
        for threads in [1, 4, 8] {
            let start = Instant::now();
            let tree = fake(threads, &Progress::default(), list).unwrap();
            println!(
                "fake, {threads} threads: {} nodes, {:?}",
                tree.len(),
                start.elapsed()
            );
            let start = Instant::now();
            let tree = walk("/usr", threads, &Progress::default(), || Fake(list_real)).unwrap();
            println!(
                "/usr, {threads} threads: {} nodes, {:?}",
                tree.len(),
                start.elapsed()
            );
        }
    }
}
