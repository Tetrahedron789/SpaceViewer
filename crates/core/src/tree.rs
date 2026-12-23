//! Compact arena holding every scanned file and folder.
//!
//! Invariants:
//! * the children of a folder occupy one contiguous id range, ordered by allocated size,
//!   largest first, as of the last build or graft;
//! * a parent's id is always smaller than its children's ids;
//! * folder sizes and counts include everything beneath them.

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

#[derive(Clone, Debug)]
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
    name_len: u16,
    flags: u16,
    ext: u16,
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
        let (name, flags) = if name.len() > usize::from(u16::MAX) {
            let mut end = usize::from(u16::MAX);
            while !name.is_char_boundary(end) {
                end -= 1;
            }
            (&name[..end], flags | flags::LOSSY_NAME)
        } else {
            (name, flags)
        };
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

/// The scanned file system below one folder or drive.
#[derive(Clone, Debug)]
pub struct Tree {
    root_path: String,
    nodes: Vec<Node>,
    names: String,
    extensions: Vec<Box<str>>,
    extension_ids: HashMap<Box<str>, u16>,
    revision: u64,
}

impl Tree {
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
        mut batches: Vec<Batch>,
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
            revision: 0,
        };
        tree.nodes.push(Node {
            allocated: 0,
            logical: 0,
            name_start: 0,
            parent: 0,
            first_child: 0,
            child_count: 0,
            files: 0,
            dirs: 0,
            modified: 0,
            name_len: 0,
            flags: root_flags | flags::DIR,
            ext: 0,
        });
        for batch in batches {
            assert_eq!(batch.first_id as usize, tree.nodes.len(), "gap in node ids");
            tree.append_batch(&batch, batch.parent);
        }
        tree.roll_up(0..count);
        tree.sort_children(0..count);
        tree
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

    /// Live children, largest first as of the last build or graft.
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

    /// Removes a node and everything beneath it, updating its ancestors.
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
        for node in doomed {
            self.nodes[node.index()].flags |= flags::REMOVED;
        }
        self.revision += 1;
        true
    }

    /// Replaces the contents of folder `id` with a freshly scanned tree of the same folder.
    ///
    /// Old descendants are marked removed; ids elsewhere stay valid.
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
        self.revision += 1;
    }

    fn adjust_ancestors(&mut self, id: NodeId, old: Totals, new: Totals) {
        let mut current = id;
        while let Some(parent) = self.parent(current) {
            let node = &mut self.nodes[parent.index()];
            node.allocated = (node.allocated - old.allocated).saturating_add(new.allocated);
            node.logical = (node.logical - old.logical).saturating_add(new.logical);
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
