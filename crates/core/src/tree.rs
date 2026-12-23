//! Compact arena holding every scanned file and folder.
//!
//! Invariants:
//! * the children of a folder occupy one contiguous id range, ordered by allocated size,
//!   largest first, as of the time the folder was scanned;
//! * a parent's id is always smaller than its children's ids;
//! * folder sizes and counts include everything beneath them;
//! * of the known names of a file, exactly one live name carries its size, and all others are
//!   [`flags::HARDLINK`].

use std::collections::HashMap;
use std::ops::Range;

/// Index of a node in a [`Tree`]. The root is always `NodeId(0)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct NodeId(pub u32);

impl NodeId {
    pub const ROOT: Self = Self(0);

    pub const fn index(self) -> usize {
        self.0 as usize
    }
}

/// Which size drives the treemap and the lists.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize,
)]
pub enum SizeMetric {
    /// Clusters actually occupied on disk.
    #[default]
    Allocated,
    /// Logical file length.
    Logical,
}

/// Bit flags describing a node.
pub mod flags {
    pub const DIR: u16 = 1 << 0;
    /// Symbolic link, junction or mount point. Never followed.
    pub const REPARSE: u16 = 1 << 1;
    pub const HIDDEN: u16 = 1 << 2;
    pub const SYSTEM: u16 = 1 << 3;
    /// Additional name of a file already counted elsewhere; contributes no size.
    pub const HARDLINK: u16 = 1 << 4;
    /// The folder could not be read, so its size is a lower bound.
    pub const DENIED: u16 = 1 << 5;
    pub const COMPRESSED: u16 = 1 << 6;
    /// The name was not valid Unicode; it cannot be turned back into a path.
    pub const LOSSY_NAME: u16 = 1 << 7;
    /// Content lives in the cloud and is not (fully) present on this disk.
    pub const CLOUD: u16 = 1 << 8;
    pub const REMOVED: u16 = 1 << 15;
}

#[derive(Clone, Debug, Default)]
struct Node {
    allocated: u64,
    logical: u64,
    name_start: u32,
    parent: u32,
    first_child: u32,
    child_count: u32,
    files: u32,
    dirs: u32,
    /// Seconds since the Unix epoch, or zero when unknown.
    modified: u32,
    /// Position in [`Tree::files`], or [`UNKNOWN`].
    file: u32,
    name_len: u16,
    flags: u16,
    ext: u16,
}

const UNKNOWN: u32 = u32::MAX;

/// Ties a node to the file it names. Nodes with equal `file` are names of the same file.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct FileName {
    /// Identifies the file on its volume. On NTFS this is the file reference: the record number
    /// in the lower 48 bits and the sequence number above.
    pub file: u64,
    pub node: u32,
}

/// One entry reported by a scanner, before it has been placed in a [`Tree`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Entry {
    pub name: String,
    pub flags: u16,
    pub allocated: u64,
    pub logical: u64,
    /// Seconds since the Unix epoch, or zero when unknown.
    pub modified: u32,
}

/// All children of one folder. `first_id` is the id of the first entry.
#[derive(Clone, Debug, Default)]
pub struct Batch {
    pub first_id: u32,
    pub parent: u32,
    names: String,
    nodes: Vec<BatchNode>,
}

#[derive(Clone, Debug)]
struct BatchNode {
    allocated: u64,
    logical: u64,
    name_start: u32,
    modified: u32,
    name_len: u16,
    flags: u16,
}

impl Batch {
    pub fn new(parent: u32) -> Self {
        Self {
            parent,
            ..Self::default()
        }
    }

    pub fn len(&self) -> usize {
        self.nodes.len()
    }

    pub fn is_empty(&self) -> bool {
        self.nodes.is_empty()
    }

    /// Appends a child. Names longer than 65,535 bytes are truncated and marked lossy.
    pub fn push(&mut self, name: &str, flags: u16, allocated: u64, logical: u64, modified: u32) {
        let (name, flags) = fit_name(name, flags);
        self.nodes.push(BatchNode {
            allocated,
            logical,
            name_start: u32::try_from(self.names.len()).expect("folder name table exceeds 4 GiB"),
            modified,
            name_len: name.len() as u16,
            flags,
        });
        self.names.push_str(name);
    }

    pub fn push_entry(&mut self, entry: &Entry) {
        self.push(
            &entry.name,
            entry.flags,
            entry.allocated,
            entry.logical,
            entry.modified,
        );
    }

    pub fn flags(&self, index: usize) -> u16 {
        self.nodes[index].flags
    }

    pub fn name(&self, index: usize) -> &str {
        let node = &self.nodes[index];
        let start = node.name_start as usize;
        &self.names[start..start + usize::from(node.name_len)]
    }

    /// Turns entry `index` into a sizeless extra name of a file counted elsewhere.
    pub fn mark_hard_link(&mut self, index: usize) {
        let node = &mut self.nodes[index];
        node.flags |= flags::HARDLINK;
        node.allocated = 0;
        node.logical = 0;
    }

    pub fn mark(&mut self, index: usize, flag: u16) {
        self.nodes[index].flags |= flag;
    }
}

fn fit_name(name: &str, flags: u16) -> (&str, u16) {
    if name.len() <= usize::from(u16::MAX) {
        return (name, flags);
    }
    let end = name.floor_char_boundary(usize::from(u16::MAX));
    (&name[..end], flags | flags::LOSSY_NAME)
}

/// Where the nodes of a [`Tree`] went when it was rebuilt.
#[derive(Clone, Debug)]
pub struct Remap(Vec<u32>);

impl Remap {
    const GONE: u32 = u32::MAX;

    /// The present id of a node, or `None` if it had been removed.
    pub fn get(&self, old: NodeId) -> Option<NodeId> {
        let new = *self.0.get(old.index())?;
        (new != Self::GONE).then_some(NodeId(new))
    }
}

/// The scanned file system below one folder or drive.
#[derive(Clone, Debug)]
pub struct Tree {
    root_path: String,
    nodes: Vec<Node>,
    names: String,
    extensions: Vec<Box<str>>,
    extension_ids: HashMap<Box<str>, u16>,
    /// Names of files known to have several, and of others until [`Self::forget_ids`]. Sorted
    /// by file; may include removed nodes.
    files: Vec<FileName>,
    revision: u64,
}

impl Tree {
    /// Dead slots worth rebuilding the tree for.
    const MIN_DEAD: usize = 100_000;

    /// Builds a tree from folder batches produced in any order.
    ///
    /// Ids must have been handed out densely: id 0 is the root, and the batches together cover
    /// `1..=n` exactly once, each parent id preceding its children. `root_flags` should include
    /// [`flags::DIR`].
    ///
    /// # Panics
    ///
    /// Panics if the batches do not satisfy that contract.
    pub fn from_batches(
        root_path: impl Into<String>,
        root_flags: u16,
        batches: Vec<Batch>,
    ) -> Self {
        Self::from_batches_with_files(root_path, root_flags, batches, Vec::new())
    }

    /// Like [`Self::from_batches`], given the identities of some or all files.
    ///
    /// A file with several names is counted under the one that comes first in `files`; the
    /// others lose their size and become [`flags::HARDLINK`].
    pub fn from_batches_with_files(
        root_path: impl Into<String>,
        root_flags: u16,
        mut batches: Vec<Batch>,
        mut files: Vec<FileName>,
    ) -> Self {
        batches.retain(|batch| !batch.is_empty());
        batches.sort_unstable_by_key(|batch| batch.first_id);
        let count = 1 + batches.iter().map(Batch::len).sum::<usize>();
        assert!(u32::try_from(count).is_ok(), "too many files to index");
        let name_bytes = batches.iter().map(|batch| batch.names.len()).sum();

        let mut tree = Self {
            root_path: root_path.into(),
            nodes: Vec::with_capacity(count),
            names: String::with_capacity(name_bytes),
            extensions: vec!["".into()],
            extension_ids: HashMap::new(),
            files: Vec::new(),
            revision: 0,
        };
        tree.nodes.push(Node {
            file: UNKNOWN,
            flags: root_flags | flags::DIR,
            ..Node::default()
        });
        for batch in batches {
            assert_eq!(batch.first_id as usize, tree.nodes.len(), "gap in node ids");
            tree.append_batch(&batch, batch.parent);
        }
        files.sort_by_key(|name| name.file);
        for pair in files.windows(2) {
            if pair[0].file == pair[1].file {
                tree.nodes[pair[1].node as usize].take_size();
            }
        }
        tree.set_files(files);
        tree.roll_up(0..count);
        tree.sort_children(0..count);
        tree.update_files(0..count);
        tree
    }

    fn set_files(&mut self, files: Vec<FileName>) {
        for name in &self.files {
            self.nodes[name.node as usize].file = UNKNOWN;
        }
        for (position, name) in files.iter().enumerate() {
            self.nodes[name.node as usize].file = position as u32;
        }
        self.files = files;
    }

    /// Corrects the node ids in `files` after the nodes of `range` have changed places.
    fn update_files(&mut self, range: Range<usize>) {
        for index in range {
            let file = self.nodes[index].file;
            if file != UNKNOWN {
                self.files[file as usize].node = index as u32;
            }
        }
    }

    /// Forgets the identity of files with a single name, which only a tree to be grafted needs.
    pub fn forget_ids(&mut self) {
        let mut files: Vec<_> = self
            .files
            .chunk_by(|a, b| a.file == b.file)
            .filter(|names| names.len() > 1)
            .flatten()
            .copied()
            .collect();
        files.shrink_to_fit();
        self.set_files(files);
    }

    fn append_batch(&mut self, batch: &Batch, parent: u32) {
        let first = self.nodes.len() as u32;
        assert!(parent < first, "parent must precede its children");
        let owner = &mut self.nodes[parent as usize];
        assert_eq!(owner.child_count, 0, "a folder may only have one batch");
        owner.first_child = first;
        owner.child_count = batch.nodes.len() as u32;
        let base = u32::try_from(self.names.len()).expect("name table exceeds 4 GiB");
        assert!(
            u32::try_from(self.names.len() + batch.names.len()).is_ok(),
            "name table exceeds 4 GiB"
        );
        self.names.push_str(&batch.names);
        for (index, node) in batch.nodes.iter().enumerate() {
            let is_dir = node.flags & flags::DIR != 0;
            let ext = if is_dir {
                0
            } else {
                self.intern_extension(batch.name(index))
            };
            self.nodes.push(Node {
                allocated: node.allocated,
                logical: node.logical,
                name_start: base + node.name_start,
                parent,
                first_child: 0,
                child_count: 0,
                files: 0,
                dirs: 0,
                modified: node.modified,
                file: UNKNOWN,
                name_len: node.name_len,
                flags: node.flags,
                ext,
            });
        }
    }

    fn intern_extension(&mut self, name: &str) -> u16 {
        let Some((stem, ext)) = name.rsplit_once('.') else {
            return 0;
        };
        if stem.is_empty() || ext.is_empty() || ext.len() > 16 || ext.contains(' ') {
            return 0;
        }
        let ext = ext.to_lowercase();
        if let Some(&id) = self.extension_ids.get(ext.as_str()) {
            return id;
        }
        let Ok(id) = u16::try_from(self.extensions.len()) else {
            return 0;
        };
        let ext: Box<str> = ext.into();
        self.extensions.push(ext.clone());
        self.extension_ids.insert(ext, id);
        id
    }

    /// Adds sizes and counts of `range` into their parents, deepest first.
    fn roll_up(&mut self, range: Range<usize>) {
        for index in range.rev() {
            if index == 0 {
                break;
            }
            let node = &self.nodes[index];
            let (allocated, logical, parent) = (node.allocated, node.logical, node.parent);
            let (files, dirs) = (node.files + node.own_files(), node.dirs + node.own_dirs());
            let parent = &mut self.nodes[parent as usize];
            parent.allocated = parent.allocated.saturating_add(allocated);
            parent.logical = parent.logical.saturating_add(logical);
            parent.files += files;
            parent.dirs += dirs;
        }
    }

    fn sort_children(&mut self, folders: Range<usize>) {
        for index in folders {
            let children = self.nodes[index].child_range();
            if children.len() < 2 {
                continue;
            }
            let names = &self.names;
            self.nodes[children.clone()].sort_unstable_by(|a, b| {
                b.allocated
                    .cmp(&a.allocated)
                    .then_with(|| b.logical.cmp(&a.logical))
                    .then_with(|| a.name(names).cmp(b.name(names)))
            });
            for child in children {
                for grandchild in self.nodes[child].child_range() {
                    self.nodes[grandchild].parent = child as u32;
                }
            }
        }
    }

    /// Total number of slots, including removed nodes.
    pub fn len(&self) -> usize {
        self.nodes.len()
    }

    pub fn is_empty(&self) -> bool {
        self.nodes[0].child_count == 0
    }

    /// Changes whenever the tree is edited; use it to key caches.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// The scanned path exactly as given, such as `C:\` or `C:\Users`.
    pub fn root_path(&self) -> &str {
        &self.root_path
    }

    /// File or folder name. The root returns its full path.
    pub fn name(&self, id: NodeId) -> &str {
        if id == NodeId::ROOT {
            &self.root_path
        } else {
            self.nodes[id.index()].name(&self.names)
        }
    }

    pub fn parent(&self, id: NodeId) -> Option<NodeId> {
        (id != NodeId::ROOT).then(|| NodeId(self.nodes[id.index()].parent))
    }

    pub fn flags(&self, id: NodeId) -> u16 {
        self.nodes[id.index()].flags
    }

    pub fn has_flag(&self, id: NodeId, flag: u16) -> bool {
        self.flags(id) & flag != 0
    }

    pub fn is_dir(&self, id: NodeId) -> bool {
        self.has_flag(id, flags::DIR)
    }

    pub fn is_removed(&self, id: NodeId) -> bool {
        self.has_flag(id, flags::REMOVED)
    }

    pub fn size(&self, id: NodeId, metric: SizeMetric) -> u64 {
        match metric {
            SizeMetric::Allocated => self.nodes[id.index()].allocated,
            SizeMetric::Logical => self.nodes[id.index()].logical,
        }
    }

    /// Files beneath a folder, not counting folders. Zero for a file.
    pub fn file_count(&self, id: NodeId) -> u32 {
        self.nodes[id.index()].files
    }

    /// Folders beneath a folder. Zero for a file.
    pub fn dir_count(&self, id: NodeId) -> u32 {
        self.nodes[id.index()].dirs
    }

    /// Last write time in seconds since the Unix epoch, if known.
    pub fn modified(&self, id: NodeId) -> Option<u32> {
        let modified = self.nodes[id.index()].modified;
        (modified != 0).then_some(modified)
    }

    /// Lowercase extension without the dot; empty for folders and extensionless files.
    pub fn extension(&self, id: NodeId) -> &str {
        &self.extensions[usize::from(self.nodes[id.index()].ext)]
    }

    /// Dense extension index, suitable for lookup tables sized [`Self::extension_count`].
    pub fn extension_id(&self, id: NodeId) -> u16 {
        self.nodes[id.index()].ext
    }

    pub fn extension_count(&self) -> usize {
        self.extensions.len()
    }

    pub fn extension_name(&self, extension: u16) -> &str {
        &self.extensions[usize::from(extension)]
    }

    /// Live children, largest first as of the time the folder was scanned.
    pub fn children(&self, id: NodeId) -> impl Iterator<Item = NodeId> + '_ {
        self.nodes[id.index()]
            .child_range()
            .filter(|&index| self.nodes[index].flags & flags::REMOVED == 0)
            .map(|index| NodeId(index as u32))
    }

    /// `id` and every live node beneath it, parents before children.
    pub fn descendants(&self, id: NodeId) -> impl Iterator<Item = NodeId> + '_ {
        let mut stack = vec![id];
        std::iter::from_fn(move || {
            let next = stack.pop()?;
            let start = stack.len();
            stack.extend(self.children(next));
            stack[start..].reverse();
            Some(next)
        })
    }

    /// Root first, ending with `id` itself.
    pub fn ancestry(&self, id: NodeId) -> Vec<NodeId> {
        let mut chain = vec![id];
        let mut current = id;
        while let Some(parent) = self.parent(current) {
            chain.push(parent);
            current = parent;
        }
        chain.reverse();
        chain
    }

    /// Whether `node` is `ancestor` or lies beneath it.
    pub fn is_within(&self, node: NodeId, ancestor: NodeId) -> bool {
        let mut current = node;
        loop {
            if current == ancestor {
                return true;
            }
            match self.parent(current) {
                // Parents always have smaller ids, so the search can stop early.
                Some(parent) if parent >= ancestor => current = parent,
                _ => return false,
            }
        }
    }

    /// Full path using backslashes.
    pub fn path(&self, id: NodeId) -> String {
        let mut path = self.root_path.clone();
        for node in self.ancestry(id).into_iter().skip(1) {
            if !path.ends_with(['\\', '/']) {
                path.push('\\');
            }
            path.push_str(self.name(node));
        }
        path
    }

    /// Whether [`Self::path`] is guaranteed to name the real file.
    pub fn has_exact_path(&self, id: NodeId) -> bool {
        self.ancestry(id)
            .into_iter()
            .all(|node| !self.has_flag(node, flags::LOSSY_NAME))
    }

    /// Finds the live node at `path`, comparing names case-insensitively.
    pub fn find(&self, path: &str) -> Option<NodeId> {
        fn trim(path: &str) -> &str {
            path.trim_end_matches(['\\', '/'])
        }
        fn same(a: &str, b: &str) -> bool {
            a.chars()
                .flat_map(char::to_lowercase)
                .eq(b.chars().flat_map(char::to_lowercase))
        }
        let mut wanted = trim(path).split(['\\', '/']);
        for part in trim(&self.root_path).split(['\\', '/']) {
            if !same(wanted.next()?, part) {
                return None;
            }
        }
        let mut current = NodeId::ROOT;
        for part in wanted {
            current = self
                .children(current)
                .find(|&child| same(self.name(child), part))?;
        }
        Some(current)
    }

    /// Removes a node and everything beneath it, updating its ancestors. Files that are known to
    /// have a name elsewhere are counted there from now on.
    ///
    /// Returns `false` for the root or an already removed node.
    pub fn remove(&mut self, id: NodeId) -> bool {
        if id == NodeId::ROOT || self.is_removed(id) {
            return false;
        }
        let node = &self.nodes[id.index()];
        let totals = Totals::of(node, true);
        self.adjust_ancestors(id, totals, Totals::default());
        let doomed: Vec<_> = self.descendants(id).collect();
        for node in &doomed {
            self.nodes[node.index()].flags |= flags::REMOVED;
        }
        for node in doomed {
            if self.is_counted(node)
                && let Some(heir) = self.surviving_name(node)
            {
                self.move_size(node, heir);
            }
        }
        self.revision += 1;
        true
    }

    fn is_counted(&self, id: NodeId) -> bool {
        !self.has_flag(id, flags::HARDLINK)
    }

    /// A live name of the file that `id` names.
    fn surviving_name(&self, id: NodeId) -> Option<NodeId> {
        let position = self.nodes[id.index()].file as usize;
        let file = self.files.get(position)?.file;
        let (before, after) = self.files.split_at(position);
        let same = |name: &&FileName| name.file == file;
        before
            .iter()
            .rev()
            .take_while(same)
            .chain(after.iter().take_while(same))
            .map(|name| NodeId(name.node))
            .find(|&node| !self.is_removed(node))
    }

    /// Counts a file under the name `to` instead of the removed name `from`.
    fn move_size(&mut self, from: NodeId, to: NodeId) {
        let size = self.nodes[from.index()].take_size();
        let node = &mut self.nodes[to.index()];
        node.flags &= !flags::HARDLINK;
        node.allocated = size.allocated;
        node.logical = size.logical;
        self.adjust_ancestors(to, Totals::default(), size);
    }

    /// Replaces the contents of folder `id` with a freshly scanned tree of the same folder.
    ///
    /// Old descendants are marked removed; ids elsewhere stay valid. Files are matched with their
    /// known names in the rest of this tree, so that each is still counted once.
    pub fn graft(&mut self, id: NodeId, replacement: &Self) {
        assert!(
            self.is_dir(id) && !self.is_removed(id),
            "graft target must be a live folder"
        );
        let old = Totals::of(&self.nodes[id.index()], false);
        let doomed: Vec<_> = self.descendants(id).skip(1).collect();
        for node in doomed {
            self.nodes[node.index()].flags |= flags::REMOVED;
        }

        let base = self.nodes.len();
        let source = &replacement.nodes;
        assert!(
            u32::try_from(base + source.len()).is_ok(),
            "too many files to index"
        );
        let extensions: Vec<u16> = (0..replacement.extension_count())
            .map(|index| match replacement.extension_name(index as u16) {
                "" => 0,
                ext => self.intern_extension(&format!("x.{ext}")),
            })
            .collect();
        let names = u32::try_from(self.names.len()).expect("name table exceeds 4 GiB");
        assert!(
            u32::try_from(self.names.len() + replacement.names.len()).is_ok(),
            "name table exceeds 4 GiB"
        );
        self.names.push_str(&replacement.names);
        // Node `n` of the replacement (n >= 1) lands at `base + n - 1`.
        let map = |index: u32| (base as u32 + index).wrapping_sub(1);
        for node in &source[1..] {
            self.nodes.push(Node {
                name_start: names + node.name_start,
                parent: if node.parent == 0 {
                    id.0
                } else {
                    map(node.parent)
                },
                first_child: if node.child_count == 0 {
                    0
                } else {
                    map(node.first_child)
                },
                file: UNKNOWN,
                ext: extensions[usize::from(node.ext)],
                ..node.clone()
            });
        }
        let root = &source[0];
        let target = &mut self.nodes[id.index()];
        target.allocated = root.allocated;
        target.logical = root.logical;
        target.files = root.files;
        target.dirs = root.dirs;
        target.child_count = root.child_count;
        target.first_child = if root.child_count == 0 {
            0
        } else {
            map(root.first_child)
        };
        target.flags = (target.flags & !flags::DENIED) | (root.flags & flags::DENIED);
        let new = Totals::of(&self.nodes[id.index()], false);
        self.adjust_ancestors(id, old, new);

        let incoming = replacement
            .files
            .iter()
            .filter(|name| !replacement.is_removed(NodeId(name.node)))
            .map(|name| FileName {
                node: map(name.node),
                ..*name
            });
        if self.match_files(incoming, base as u32) {
            let added = base..self.nodes.len();
            self.sort_children(id.index()..id.index() + 1);
            self.sort_children(added.clone());
            self.update_files(added);
        }
        self.revision += 1;
    }

    /// Adds the names of files grafted at `base` and above, and makes sure that each file is
    /// counted once. Returns whether any of the new names lost its size.
    ///
    /// A new file is only remembered if it has several names or was known before.
    fn match_files(&mut self, incoming: impl Iterator<Item = FileName>, base: u32) -> bool {
        let mut all = self.files.clone();
        all.extend(incoming);
        // Stable, so the old names of each file come first.
        all.sort_by_key(|name| name.file);
        let mut files = Vec::with_capacity(self.files.len());
        let mut has_changed = false;
        for names in all.chunk_by(|a, b| a.file == b.file) {
            let (old, new) = names.split_at(names.partition_point(|name| name.node < base));
            let mut old = old.iter().map(|name| NodeId(name.node));
            if let Some(counted) = old.clone().find(|&node| self.is_counted(node)) {
                if !self.is_removed(counted) {
                    for node in new.iter().map(|name| NodeId(name.node)) {
                        if self.is_counted(node) {
                            let size = self.nodes[node.index()].take_size();
                            self.adjust_ancestors(node, size, Totals::default());
                            has_changed = true;
                        }
                    }
                } else if new.is_empty()
                    && let Some(heir) = old.find(|&node| !self.is_removed(node))
                {
                    self.move_size(counted, heir);
                }
            }
            let is_known = names.len() > 1;
            files.extend(names.iter().filter(|name| {
                (is_known || name.node < base) && !self.is_removed(NodeId(name.node))
            }));
        }
        files.shrink_to_fit();
        self.set_files(files);
        has_changed
    }

    /// Drops the slots of removed nodes if they take up most of the tree. All node ids change
    /// then, as told by the result; otherwise nothing happens.
    pub fn compact(&mut self) -> Option<Remap> {
        let dead = self.len() - self.live();
        (dead >= Self::MIN_DEAD && dead > self.len() / 2).then(|| self.rebuild(None))
    }

    /// Adds an empty folder to the live folder `parent`. All node ids change, as told by the
    /// result, which makes this too slow for more than the odd folder.
    pub fn insert_folder(&mut self, parent: NodeId, name: &str, flags: u16) -> Remap {
        assert!(
            self.is_dir(parent) && !self.is_removed(parent),
            "the parent must be a live folder"
        );
        self.rebuild(Some((parent, name, flags)))
    }

    /// Number of live nodes, including the root.
    fn live(&self) -> usize {
        let root = &self.nodes[0];
        1 + root.files as usize + root.dirs as usize
    }

    /// Copies the live nodes, in the same order, and optionally adds a folder.
    fn rebuild(&mut self, folder: Option<(NodeId, &str, u16)>) -> Remap {
        // The place after its siblings keeps them together and suits an empty folder.
        let place = folder.map(|(parent, ..)| {
            let siblings = self.nodes[parent.index()].child_range();
            if siblings.is_empty() {
                self.nodes.len()
            } else {
                siblings.end
            }
        });
        let count = self.live() + usize::from(folder.is_some());
        assert!(u32::try_from(count).is_ok(), "too many files to index");
        let old = std::mem::replace(&mut self.nodes, Vec::with_capacity(count));
        let is_live = |node: &&Node| node.flags & flags::REMOVED == 0;
        let lengths = old.iter().filter(is_live).map(|node| node.name_len);
        let name_bytes =
            lengths.map(usize::from).sum::<usize>() + folder.map_or(0, |(_, name, _)| name.len());
        assert!(
            u32::try_from(name_bytes).is_ok(),
            "name table exceeds 4 GiB"
        );
        let names = std::mem::replace(&mut self.names, String::with_capacity(name_bytes));

        let mut remap = Remap(vec![Remap::GONE; old.len()]);
        remap.0[0] = 0;
        self.nodes.push(Node {
            first_child: 0,
            child_count: 0,
            ..old[0].clone()
        });
        for index in 1..=old.len() {
            if place == Some(index)
                && let Some((parent, name, flags)) = folder
            {
                let (name, flags) = fit_name(name, flags | flags::DIR);
                let node = Node {
                    flags,
                    ..Node::default()
                };
                let id = self.push_child(remap.0[parent.index()], node, name);
                let added = Totals {
                    dirs: 1,
                    ..Totals::default()
                };
                self.adjust_ancestors(id, Totals::default(), added);
            }
            if let Some(node) = old.get(index).filter(is_live) {
                let parent = remap.0[node.parent as usize];
                remap.0[index] = self.push_child(parent, node.clone(), node.name(&names)).0;
            }
        }

        let files = std::mem::take(&mut self.files);
        let files = files.into_iter().filter_map(|name| {
            let node = remap.get(NodeId(name.node))?.0;
            Some(FileName { node, ..name })
        });
        self.set_files(files.collect());
        self.revision += 1;
        remap
    }

    /// Appends a node without children. Siblings must be added one after the other.
    fn push_child(&mut self, parent: u32, node: Node, name: &str) -> NodeId {
        let id = self.nodes.len() as u32;
        let owner = &mut self.nodes[parent as usize];
        if owner.child_count == 0 {
            owner.first_child = id;
        }
        owner.child_count += 1;
        self.nodes.push(Node {
            name_start: self.names.len() as u32,
            name_len: name.len() as u16,
            parent,
            first_child: 0,
            child_count: 0,
            file: UNKNOWN,
            ..node
        });
        self.names.push_str(name);
        NodeId(id)
    }

    fn adjust_ancestors(&mut self, id: NodeId, old: Totals, new: Totals) {
        let mut current = id;
        while let Some(parent) = self.parent(current) {
            let node = &mut self.nodes[parent.index()];
            node.allocated = node
                .allocated
                .saturating_sub(old.allocated)
                .saturating_add(new.allocated);
            node.logical = node
                .logical
                .saturating_sub(old.logical)
                .saturating_add(new.logical);
            node.files = node.files - old.files + new.files;
            node.dirs = node.dirs - old.dirs + new.dirs;
            current = parent;
        }
    }
}

#[derive(Clone, Copy, Default)]
struct Totals {
    allocated: u64,
    logical: u64,
    files: u32,
    dirs: u32,
}

impl Totals {
    fn of(node: &Node, include_self: bool) -> Self {
        Self {
            allocated: node.allocated,
            logical: node.logical,
            files: node.files + if include_self { node.own_files() } else { 0 },
            dirs: node.dirs + if include_self { node.own_dirs() } else { 0 },
        }
    }
}

impl Node {
    fn child_range(&self) -> Range<usize> {
        let start = self.first_child as usize;
        start..start + self.child_count as usize
    }

    fn name<'a>(&self, names: &'a str) -> &'a str {
        let start = self.name_start as usize;
        &names[start..start + usize::from(self.name_len)]
    }

    /// Turns this into an additional name of a file counted elsewhere.
    fn take_size(&mut self) -> Totals {
        self.flags |= flags::HARDLINK;
        Totals {
            allocated: std::mem::take(&mut self.allocated),
            logical: std::mem::take(&mut self.logical),
            ..Totals::default()
        }
    }

    fn own_files(&self) -> u32 {
        u32::from(self.flags & flags::DIR == 0)
    }

    fn own_dirs(&self) -> u32 {
        u32::from(self.flags & flags::DIR != 0)
    }
}

#[cfg(any(test, feature = "test-util"))]
pub mod testing {
    //! Terse tree construction for tests.
    use super::*;

    /// A file or folder literal.
    pub enum Item<'a> {
        File(&'a str, u64),
        Dir(&'a str, Vec<Item<'a>>),
    }
    pub use Item::{Dir, File};

    /// Builds a tree whose allocated and logical sizes are equal.
    pub fn tree(root: &str, items: Vec<Item<'_>>) -> Tree {
        let mut batches = Vec::new();
        let mut next = 1;
        let mut queue = std::collections::VecDeque::from([(0, items)]);
        while let Some((parent, items)) = queue.pop_front() {
            let mut batch = Batch::new(parent);
            batch.first_id = next;
            for item in items {
                match item {
                    File(name, size) => batch.push(name, 0, size, size, 0),
                    Dir(name, children) => {
                        batch.push(name, flags::DIR, 0, 0, 0);
                        queue.push_back((next, children));
                    }
                }
                next += 1;
            }
            batches.push(batch);
        }
        Tree::from_batches(root, flags::DIR, batches)
    }
}

#[cfg(test)]
mod tests {
    use super::testing::{Dir, File, tree};
    use super::*;

    fn sample() -> Tree {
        tree(
            "C:\\",
            vec![
                File("small.TXT", 10),
                Dir(
                    "Users",
                    vec![
                        File("a.zip", 500),
                        Dir("Deep", vec![File("b.mp4", 300), File("noext", 1)]),
                    ],
                ),
                Dir("Empty", vec![]),
            ],
        )
    }

    fn check(tree: &Tree) {
        for id in tree.descendants(NodeId::ROOT) {
            if !tree.is_dir(id) {
                continue;
            }
            let children: Vec<_> = tree.children(id).collect();
            let sum: u64 = children
                .iter()
                .map(|&c| tree.size(c, SizeMetric::Allocated))
                .sum();
            assert_eq!(
                sum,
                tree.size(id, SizeMetric::Allocated),
                "{}",
                tree.path(id)
            );
            let files = tree
                .descendants(id)
                .filter(|&node| !tree.is_dir(node))
                .count();
            assert_eq!(files, tree.file_count(id) as usize);
            let dirs = tree
                .descendants(id)
                .filter(|&node| tree.is_dir(node))
                .count();
            assert_eq!(dirs - 1, tree.dir_count(id) as usize);
            for child in children {
                assert_eq!(tree.parent(child), Some(id));
                assert!(child > id);
            }
        }
    }

    #[test]
    fn rolls_up_and_sorts() {
        let tree = sample();
        check(&tree);
        assert_eq!(tree.size(NodeId::ROOT, SizeMetric::Allocated), 811);
        let names: Vec<_> = tree
            .children(NodeId::ROOT)
            .map(|id| tree.name(id).to_owned())
            .collect();
        assert_eq!(names, ["Users", "small.TXT", "Empty"]);
    }

    #[test]
    fn paths_round_trip() {
        let tree = sample();
        for id in tree.descendants(NodeId::ROOT) {
            assert_eq!(tree.find(&tree.path(id)), Some(id));
            assert_eq!(tree.find(&tree.path(id).to_uppercase()), Some(id));
        }
        assert_eq!(
            tree.path(tree.find("c:/users/deep").unwrap()),
            "C:\\Users\\Deep"
        );
        assert_eq!(tree.find("D:\\Users"), None);
        assert_eq!(tree.find("C:\\Nope"), None);
        let nested = super::testing::tree("C:\\Users\\me", vec![File("x", 1)]);
        let id = nested.find("C:\\Users\\me\\x").unwrap();
        assert_eq!(nested.path(id), "C:\\Users\\me\\x");
        assert_eq!(nested.find("C:\\Users"), None);
    }

    #[test]
    fn extensions_are_interned_lowercase() {
        let tree = sample();
        let id = tree.find("C:\\small.txt").unwrap();
        assert_eq!(tree.extension(id), "txt");
        assert_eq!(
            tree.extension(tree.find("C:\\Users\\Deep\\noext").unwrap()),
            ""
        );
        assert_eq!(tree.extension(tree.find("C:\\Users").unwrap()), "");
    }

    #[test]
    fn removal_updates_ancestors_once() {
        let mut tree = sample();
        let deep = tree.find("C:\\Users\\Deep").unwrap();
        let inner = tree.find("C:\\Users\\Deep\\b.mp4").unwrap();
        assert!(tree.remove(inner));
        check(&tree);
        assert!(!tree.remove(inner));
        assert!(tree.remove(deep));
        assert!(!tree.remove(NodeId::ROOT));
        check(&tree);
        assert_eq!(tree.size(NodeId::ROOT, SizeMetric::Allocated), 510);
        assert_eq!(tree.find("C:\\Users\\Deep"), None);
    }

    #[test]
    fn graft_replaces_a_folder() {
        let mut tree = sample();
        let users = tree.find("C:\\Users").unwrap();
        let old = tree.find("C:\\Users\\a.zip").unwrap();
        let fresh = super::testing::tree(
            "C:\\Users",
            vec![File("new.iso", 9000), Dir("Sub", vec![File("z.rs", 5)])],
        );
        tree.graft(users, &fresh);
        check(&tree);
        assert!(tree.is_removed(old));
        assert_eq!(tree.size(NodeId::ROOT, SizeMetric::Allocated), 9015);
        let z = tree.find("C:\\Users\\Sub\\z.rs").unwrap();
        assert_eq!(tree.extension(z), "rs");
        assert_eq!(tree.path(z), "C:\\Users\\Sub\\z.rs");
        tree.graft(users, &super::testing::tree("C:\\Users", vec![]));
        check(&tree);
        assert_eq!(tree.size(NodeId::ROOT, SizeMetric::Allocated), 10);
    }

    #[test]
    fn long_names_are_cut_between_characters() {
        let name = "é".repeat(40_000);
        let mut tree = tree("C:\\", vec![File(&format!("x{name}"), 1)]);
        let file = tree.children(NodeId::ROOT).next().unwrap();
        assert_eq!(tree.name(file).len(), 65_535);
        assert!(tree.has_flag(file, flags::LOSSY_NAME));
        tree.insert_folder(NodeId::ROOT, &name, flags::HIDDEN);
        let folder = tree.children(NodeId::ROOT).last().unwrap();
        assert_eq!(tree.name(folder).len(), 65_534);
        assert_eq!(
            tree.flags(folder),
            flags::DIR | flags::HIDDEN | flags::LOSSY_NAME
        );
        check(&tree);
    }

    #[test]
    fn is_within_walks_up() {
        let tree = sample();
        let users = tree.find("C:\\Users").unwrap();
        let file = tree.find("C:\\Users\\Deep\\b.mp4").unwrap();
        assert!(tree.is_within(file, users));
        assert!(tree.is_within(users, users));
        assert!(!tree.is_within(users, file));
        assert!(!tree.is_within(tree.find("C:\\Empty").unwrap(), users));
    }
}
