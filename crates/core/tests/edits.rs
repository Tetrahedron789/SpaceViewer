//! Edits random trees with hard links and compares them with a naive model.

use spaceviewer_core::tree::{Batch, FileName, Remap, flags};
use spaceviewer_core::walk::{Lister, Progress, walk};
use spaceviewer_core::{NodeId, SizeMetric, Tree};
use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::time::Instant;

/// Small deterministic generator (SplitMix64).
struct Random(u64);

impl Random {
    fn below(&mut self, limit: usize) -> usize {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut mixed = self.0;
        mixed = (mixed ^ (mixed >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        mixed = (mixed ^ (mixed >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        ((mixed ^ (mixed >> 31)) % limit as u64) as usize
    }

    fn pick<T: Clone>(&mut self, items: impl Iterator<Item = T>) -> Option<T> {
        let items: Vec<_> = items.collect();
        (!items.is_empty()).then(|| items[self.below(items.len())].clone())
    }
}

/// Files by path with their identity; `None` is a folder. Paths use `/` and start with `R`.
type Disk = BTreeMap<String, Option<u64>>;

fn is_within(path: &str, folder: &str) -> bool {
    path.strip_prefix(folder)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

fn size_of(file: u64) -> (u64, u64) {
    (file * 7919 % 1000 * 512, file * 104_729 % 5000)
}

struct DiskLister<'a>(&'a Disk);

impl Lister for DiskLister<'_> {
    fn list(&mut self, path: &str, batch: &mut Batch, ids: &mut Vec<u64>) -> io::Result<()> {
        let prefix = path.replace('\\', "/") + "/";
        for (path, file) in self.0.range(prefix.clone()..) {
            let Some(name) = path.strip_prefix(&prefix) else {
                break;
            };
            if name.contains('/') {
                continue;
            }
            match *file {
                Some(file) => {
                    let (allocated, logical) = size_of(file);
                    batch.push(name, 0, allocated, logical, 0);
                }
                None => batch.push(name, flags::DIR, 0, 0, 0),
            }
            ids.push(file.unwrap_or(0));
        }
        Ok(())
    }
}

fn scan(disk: &Disk, folder: &str) -> Tree {
    walk(folder, 1, &Progress::default(), || DiskLister(disk)).unwrap()
}

/// What the tree should hold.
struct Model {
    shown: Disk,
    /// Names whose identity the tree knows.
    known: BTreeSet<String>,
    /// Identities the tree knows, which outlast their last name until the next graft.
    files: BTreeSet<u64>,
}

impl Model {
    fn new(disk: &Disk, forget: bool) -> Self {
        let mut model = Self {
            shown: disk.clone(),
            known: BTreeSet::new(),
            files: BTreeSet::new(),
        };
        model.learn("R", !forget);
        model
    }

    /// Notes the names in `folder` that are worth it.
    fn learn(&mut self, folder: &str, all: bool) {
        let mut names = BTreeMap::<u64, Vec<&String>>::new();
        for (path, file) in &self.shown {
            if let Some(file) = file
                && is_within(path, folder)
            {
                names.entry(*file).or_default().push(path);
            }
        }
        for (file, names) in names {
            if all || names.len() > 1 || self.files.contains(&file) {
                self.known.extend(names.into_iter().cloned());
            }
        }
        self.settle();
    }

    fn settle(&mut self) {
        self.files = self.known.iter().filter_map(|n| self.shown[n]).collect();
    }

    fn remove(&mut self, folder: &str) {
        self.shown.retain(|path, _| !is_within(path, folder));
        self.known.retain(|path| !is_within(path, folder));
    }

    fn graft(&mut self, disk: &Disk, folder: &str) {
        self.remove(folder);
        let new = disk.iter().filter(|(path, _)| is_within(path, folder));
        self.shown
            .extend(new.map(|(path, file)| (path.clone(), *file)));
        self.learn(folder, false);
    }

    fn check(&self, tree: &Tree, context: &str) {
        let ids: Vec<_> = tree.descendants(NodeId::ROOT).collect();
        let mut names = BTreeMap::<u64, (u32, u32)>::new();
        let mut totals = BTreeMap::<String, (u64, u64, u32, u32)>::new();
        let mut last = BTreeMap::new();
        for &id in &ids {
            let path = tree.path(id).replace('\\', "/");
            let file = self.shown.get(&path);
            let file = file.unwrap_or_else(|| panic!("{context}: {path} should not exist"));
            assert_eq!(tree.is_dir(id), file.is_none(), "{context}: {path}");
            assert!(!tree.is_removed(id));
            // Takes quadratic time in large folders.
            assert!(
                ids.len() > 5000 || tree.find(&path) == Some(id),
                "{context}: {path}"
            );
            if let Some(parent) = tree.parent(id) {
                assert!(parent < id, "{context}: {path}");
                assert!(last.insert(parent, id).is_none_or(|last| last < id));
            }
            let sizes = [SizeMetric::Allocated, SizeMetric::Logical].map(|m| tree.size(id, m));
            if let &Some(file) = file {
                let extra = tree.has_flag(id, flags::HARDLINK);
                let expected = if extra { (0, 0) } else { size_of(file) };
                assert_eq!(sizes, [expected.0, expected.1], "{context}: {path}");
                if self.known.contains(&path) {
                    let (count, counted) = names.entry(file).or_default();
                    *count += 1;
                    *counted += u32::from(!extra);
                } else {
                    assert!(!extra, "{context}: {path} is counted nowhere");
                }
            }
            let mut folder = &path[..];
            while let Some((parent, _)) = folder.rsplit_once('/') {
                let total = totals.entry(parent.to_owned()).or_default();
                if file.is_some() {
                    *total = (total.0 + sizes[0], total.1 + sizes[1], total.2 + 1, total.3);
                } else {
                    total.3 += 1;
                }
                folder = parent;
            }
        }
        assert_eq!(ids.len(), self.shown.len(), "{context}");
        for (file, (_, counted)) in names {
            assert_eq!(counted, 1, "{context}: file {file}");
        }
        for &id in ids.iter().filter(|&&id| tree.is_dir(id)) {
            let path = tree.path(id).replace('\\', "/");
            let actual = (
                tree.size(id, SizeMetric::Allocated),
                tree.size(id, SizeMetric::Logical),
                tree.file_count(id),
                tree.dir_count(id),
            );
            let expected = totals.get(&path).copied().unwrap_or_default();
            assert_eq!(actual, expected, "{context}: {path}");
        }
    }
}

/// Runs an edit that changes ids and checks where the nodes went.
fn follow(tree: &mut Tree, edit: impl FnOnce(&mut Tree) -> Option<Remap>) -> bool {
    let live: BTreeMap<_, _> = tree
        .descendants(NodeId::ROOT)
        .map(|id| {
            (
                id,
                (tree.path(id), tree.flags(id), tree.extension(id).to_owned()),
            )
        })
        .collect();
    let (slots, revision) = (tree.len(), tree.revision());
    let Some(remap) = edit(tree) else {
        assert_eq!((slots, revision), (tree.len(), tree.revision()));
        return false;
    };
    assert_ne!(tree.revision(), revision);
    for id in (0..slots as u32 + 1).map(NodeId) {
        let new = remap.get(id).map(|new| {
            assert!(!tree.is_removed(new));
            (
                tree.path(new),
                tree.flags(new),
                tree.extension(new).to_owned(),
            )
        });
        assert_eq!(new.as_ref(), live.get(&id));
    }
    true
}

/// Creates or deletes files, links and folders below `folder`.
fn shuffle(random: &mut Random, disk: &mut Disk, folder: &str, changes: usize, next: &mut u64) {
    let within = |disk: &Disk, dirs: bool| -> Vec<String> {
        let paths = disk.iter().filter(|(path, _)| is_within(path, folder));
        paths
            .filter(|(_, file)| file.is_none() == dirs)
            .map(|(path, _)| path.clone())
            .collect()
    };
    for _ in 0..changes {
        let parent = random.pick(within(disk, true).into_iter()).unwrap();
        let path = format!(
            "{parent}/{}.{}",
            random.below(12),
            ["a", "b"][random.below(2)]
        );
        match random.below(10) {
            0 if parent != folder => disk.retain(|path, _| !is_within(path, &parent)),
            1..3 => {
                if let Some(path) = random.pick(within(disk, false).into_iter()) {
                    disk.remove(&path);
                }
            }
            _ if disk.contains_key(&path) => {}
            3 => _ = disk.insert(path, None),
            4..7 => {
                // A further name for any file on the disk.
                if let Some(file) = random.pick(disk.values().flatten().copied()) {
                    disk.insert(path, Some(file));
                }
            }
            _ => {
                *next += 1;
                disk.insert(path, Some(*next));
            }
        }
    }
}

#[test]
fn random_edits_match_a_naive_model() {
    for seed in 0..600 {
        let mut random = Random(seed);
        let mut disk = Disk::from([("R".to_owned(), None)]);
        let mut next = 0;
        shuffle(&mut random, &mut disk, "R", 60, &mut next);
        let forget = seed % 2 == 0;
        let mut tree = scan(&disk, "R");
        if forget {
            tree.forget_ids();
        }
        let mut model = Model::new(&disk, forget);
        model.check(&tree, &format!("seed {seed}"));
        for step in 0..12 {
            let context = format!("seed {seed}, step {step}");
            let shown = model.shown.iter();
            match random.below(6) {
                0..3 => {
                    // Files elsewhere may have changed unnoticed.
                    shuffle(&mut random, &mut disk, "R", 6, &mut next);
                    let folders = shown.filter(|(path, file)| {
                        file.is_none() && disk.get(*path).is_some_and(Option::is_none)
                    });
                    let folder = random.pick(folders.map(|(path, _)| path.clone())).unwrap();
                    shuffle(&mut random, &mut disk, &folder, 10, &mut next);
                    let id = tree.find(&folder).unwrap();
                    tree.graft(id, &scan(&disk, &folder));
                    model.graft(&disk, &folder);
                }
                3 | 4 => {
                    let path = random.pick(shown.map(|(path, _)| path.clone())).unwrap();
                    assert_eq!(tree.remove(tree.find(&path).unwrap()), path != "R");
                    if path != "R" {
                        disk.retain(|name, _| !is_within(name, &path));
                        model.remove(&path);
                    }
                }
                _ => {
                    let folders = shown.filter(|(_, file)| file.is_none());
                    let folder = random.pick(folders.map(|(path, _)| path.clone())).unwrap();
                    let path = format!("{folder}/$bin{step}");
                    let id = tree.find(&folder).unwrap();
                    follow(&mut tree, |tree| {
                        Some(tree.insert_folder(id, &format!("$bin{step}"), flags::HIDDEN))
                    });
                    let bin = tree.find(&path).unwrap();
                    assert_eq!(tree.flags(bin), flags::DIR | flags::HIDDEN);
                    assert_eq!(tree.len(), model.shown.len() + 1, "{context}");
                    model.shown.insert(path.clone(), None);
                    if disk.contains_key(&folder) {
                        disk.insert(path, None);
                    }
                    model.settle();
                }
            }
            model.check(&tree, &context);
        }
        follow(&mut tree, |tree| tree.compact());
    }
}

#[test]
fn compacts_a_tree_that_is_mostly_dead() {
    let mut disk = Disk::from([("R".to_owned(), None)]);
    for folder in ["a", "b", "b/c"] {
        disk.insert(format!("R/{folder}"), None);
        for file in 0..8000 {
            // Every fourth file has a name in each folder.
            let id = if file % 4 == 0 {
                file + 1
            } else {
                disk.len() as u64 * 4
            };
            disk.insert(format!("R/{folder}/{file}.x"), Some(id));
        }
    }
    let mut tree = scan(&disk, "R");
    tree.forget_ids();
    let mut model = Model::new(&disk, true);
    let mut compactions = 0;
    for round in 0..12 {
        disk.remove(&format!("R/b/{round}.x"));
        let folder = tree.find("R/b").unwrap();
        tree.graft(folder, &scan(&disk, "R/b"));
        model.graft(&disk, "R/b");
        if follow(&mut tree, Tree::compact) {
            compactions += 1;
            assert_eq!(tree.len(), model.shown.len());
            model.settle();
        }
    }
    assert_eq!(compactions, 1);
    model.check(&tree, "after grafts");
    let folder = tree.find("R/a").unwrap();
    tree.remove(folder);
    model.remove("R/a");
    model.check(&tree, "after removal");
}

/// Builds `R` with the files `a/x` and `b/y`, two names of the same file.
fn pair() -> Tree {
    let mut batches = Vec::new();
    for (parent, first_id, name, flags, size) in [
        (0, 1, "a", flags::DIR, 0),
        (1, 3, "x", 0, 1000),
        (2, 4, "y", 0, 1000),
    ] {
        let mut batch = Batch::new(parent);
        batch.first_id = first_id;
        batch.push(name, flags, size, size, 0);
        if parent == 0 {
            batch.push("b", flags, 0, 0, 0);
        }
        batches.push(batch);
    }
    let files = [3, 4].map(|node| FileName { file: 77, node });
    Tree::from_batches_with_files("R", flags::DIR, batches, files.into())
}

fn sizes<const N: usize>(tree: &Tree, paths: [&str; N]) -> [Option<(u64, bool)>; N] {
    paths.map(|path| {
        let id = tree.find(path)?;
        let extra = tree.has_flag(id, flags::HARDLINK);
        Some((tree.size(id, SizeMetric::Allocated), extra))
    })
}

#[test]
fn a_rescan_does_not_count_a_file_twice() {
    let mut tree = pair();
    let folder = Disk::from([("R/b/y".into(), Some(77)), ("R/b/z".into(), Some(77))]);
    let fresh = scan(&folder, "R/b");
    assert_ne!(fresh.size(NodeId::ROOT, SizeMetric::Allocated), 0);
    tree.graft(tree.find("R/b").unwrap(), &fresh);
    let (full, extra) = (Some((1000, false)), Some((0, true)));
    assert_eq!(
        sizes(&tree, ["R", "R/a/x", "R/b/y", "R/b/z"]),
        [full, full, extra, extra]
    );
}

#[test]
fn deleting_the_counted_name_frees_nothing() {
    let mut tree = pair();
    let paths = ["R", "R/a", "R/b", "R/a/x", "R/b/y"];
    tree.remove(tree.find("R/a/x").unwrap());
    let full = Some((1000, false));
    let empty = Some((0, false));
    assert_eq!(sizes(&tree, paths), [full, empty, full, None, full]);
    // The rescan of a folder that lost its last name leaves nothing to hand over.
    tree.graft(tree.find("R/b").unwrap(), &scan(&Disk::new(), "R/b"));
    assert_eq!(sizes(&tree, paths), [empty, empty, empty, None, None]);
}

/// `cargo test --release -p spaceviewer-core --test edits -- --ignored --nocapture`
#[test]
#[ignore = "benchmark"]
fn edit_speed() {
    const FOLDERS: u32 = 10_000;
    const FILES: u32 = 100;
    let build = |with_files: bool| {
        // Two halves of 5,000 folders; every fifth file of the second also has a name in the first.
        let mut top = Batch::new(0);
        top.first_id = 1;
        top.push("a", flags::DIR, 0, 0, 0);
        top.push("b", flags::DIR, 0, 0, 0);
        let mut batches = vec![top];
        let mut files = Vec::new();
        for half in 0..2 {
            let mut batch = Batch::new(1 + half);
            batch.first_id = 3 + half * FOLDERS / 2;
            for index in 0..FOLDERS / 2 {
                batch.push(&format!("folder {index}"), flags::DIR, 0, 0, 0);
            }
            batches.push(batch);
        }
        for folder in 0..FOLDERS {
            let mut batch = Batch::new(3 + folder);
            batch.first_id = 3 + FOLDERS + folder * FILES;
            for index in 0..FILES {
                let number = folder * FILES + index;
                let size = u64::from(number * 7919 % 100_003);
                batch.push(&format!("file {number}.txt"), 0, size, size, 0);
                let file = if index % 5 == 0 {
                    number % (FOLDERS / 2 * FILES)
                } else {
                    number
                };
                files.push(FileName {
                    file: 1 << 48 | u64::from(file),
                    node: batch.first_id + index,
                });
            }
            batches.push(batch);
        }
        if !with_files {
            files.clear();
        }
        let start = Instant::now();
        let tree = Tree::from_batches_with_files("R", flags::DIR, batches, files);
        println!("build, identities {with_files}: {:?}", start.elapsed());
        tree
    };
    build(false);
    let mut tree = build(true);
    let start = Instant::now();
    tree.forget_ids();
    println!("forget_ids: {:?}", start.elapsed());
    let half = tree.find("R/a").unwrap();
    let start = Instant::now();
    let first = tree.children(half).next().unwrap();
    tree.remove(first);
    println!("remove 100 files: {:?}", start.elapsed());
    let start = Instant::now();
    tree.remove(half);
    println!(
        "remove 500,000 files, 100,000 of them linked: {:?}",
        start.elapsed()
    );
    let other = tree.find("R/b").unwrap();
    let fresh = build(true);
    let start = Instant::now();
    tree.graft(other, &fresh);
    println!("graft 1,000,000 files: {:?}", start.elapsed());
    let slots = tree.len();
    let start = Instant::now();
    tree.insert_folder(NodeId::ROOT, "bin", 0);
    println!("rebuild {slots} to {}: {:?}", tree.len(), start.elapsed());
    tree.remove(tree.find("R/b/a").unwrap());
    tree.remove(tree.find("R/b/b/folder 0").unwrap());
    let slots = tree.len();
    let start = Instant::now();
    assert!(tree.compact().is_some());
    println!("compact {slots} to {}: {:?}", tree.len(), start.elapsed());
}
