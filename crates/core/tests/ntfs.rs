//! Scans real NTFS volumes made by ntfs-3g and synthetic ones covering what it cannot produce.

use spaceviewer_core::ntfs::{Volume, scan};
use spaceviewer_core::tree::{Batch, flags::*};
use spaceviewer_core::walk::{Lister, Progress, ScanError, walk};
use spaceviewer_core::{NodeId, SizeMetric, Tree};
use std::collections::BTreeMap;
use std::io;
use std::sync::atomic::Ordering;

/// A volume in memory that insists on properly aligned access.
struct Image {
    bytes: Vec<u8>,
    sector: usize,
}

impl Volume for Image {
    fn read_at(&self, offset: u64, buffer: &mut [u8]) -> io::Result<()> {
        let offset = offset as usize;
        assert_eq!(offset % self.sector, 0, "misaligned offset");
        assert_eq!(buffer.len() % self.sector, 0, "misaligned length");
        assert_eq!(buffer.as_ptr().addr() % 4096, 0, "misaligned buffer");
        let source = offset
            .checked_add(buffer.len())
            .and_then(|end| self.bytes.get(offset..end))
            .ok_or(io::ErrorKind::UnexpectedEof)?;
        buffer.copy_from_slice(source);
        Ok(())
    }
}

fn scan_quietly(volume: &impl Volume) -> Result<Tree, ScanError> {
    scan(volume, "X:\\", &Progress::default())
}

#[derive(Debug, PartialEq, Eq)]
struct Item {
    flags: u16,
    allocated: u64,
    logical: u64,
    modified: u32,
}

fn items(tree: &Tree) -> BTreeMap<String, Item> {
    let nodes: Vec<_> = tree.descendants(NodeId::ROOT).skip(1).collect();
    let items: BTreeMap<_, _> = nodes
        .iter()
        .map(|&id| {
            let path = tree.path(id)[3..].replace('\\', "/");
            let item = Item {
                flags: tree.flags(id),
                allocated: tree.size(id, SizeMetric::Allocated),
                logical: tree.size(id, SizeMetric::Logical),
                modified: tree.modified(id).unwrap_or(0),
            };
            (path, item)
        })
        .collect();
    assert_eq!(items.len(), nodes.len(), "duplicate paths");
    items
}

/// Flags, allocated and logical size.
fn facts(tree: &Tree, path: &str) -> Option<(u16, u64, u64)> {
    let id = tree.find(&format!("X:\\{path}"))?;
    Some((
        tree.flags(id),
        tree.size(id, SizeMetric::Allocated),
        tree.size(id, SizeMetric::Logical),
    ))
}

/// A 16 MiB volume written by ntfs-3g, reduced to the areas the scanner reads. The file is a
/// list of (zeros to skip: u32, length: u16, bytes).
fn real_image() -> Image {
    let mut bytes = vec![0; 16 << 20];
    let mut packed = &include_bytes!("data/ntfs-3g.img")[..];
    let mut position = 0;
    while let Some((header, rest)) = packed.split_first_chunk::<6>() {
        let [a, b, c, d, e, f] = *header;
        position += u32::from_le_bytes([a, b, c, d]) as usize;
        let (data, rest) = rest.split_at(usize::from(u16::from_le_bytes([e, f])));
        bytes[position..position + data.len()].copy_from_slice(data);
        position += data.len();
        packed = rest;
    }
    Image { bytes, sector: 512 }
}

#[test]
fn matches_a_directory_walk_of_a_real_volume() {
    // Recorded by scanning and comparing with a mount of the same volume. It has hard links,
    // named streams, sparse, compressed, WOF, cloud and fragmented files, links and junctions.
    let expected: BTreeMap<_, _> = include_str!("data/ntfs-3g.tsv")
        .lines()
        .map(|line| {
            let mut fields = line.split('\t');
            let mut field = || fields.next().unwrap();
            let item = (
                field().to_owned(),
                Item {
                    flags: u16::from_str_radix(field(), 16).unwrap(),
                    allocated: field().parse().unwrap(),
                    logical: field().parse().unwrap(),
                    modified: field().parse().unwrap(),
                },
            );
            assert_eq!(fields.next(), None);
            item
        })
        .collect();
    let progress = Progress::default();
    let tree = scan(&real_image(), "X:\\", &progress).unwrap();
    assert_eq!(items(&tree), expected);
    assert_eq!(tree.flags(NodeId::ROOT), DIR);
    assert_eq!(tree.root_path(), "X:\\");

    assert_eq!(progress.permille.load(Ordering::Relaxed), 1000);
    assert_eq!(
        progress.bytes.load(Ordering::Relaxed),
        tree.size(NodeId::ROOT, SizeMetric::Allocated)
    );
    assert_eq!(
        progress.files.load(Ordering::Relaxed) + progress.folders.load(Ordering::Relaxed),
        tree.len() as u64 - 1
    );
}

/// Volumes of every geometry straight from mkntfs, where it is installed.
#[test]
fn reads_every_cluster_and_sector_size() {
    let directory = std::env::temp_dir().join(format!("spaceviewer-ntfs-{}", std::process::id()));
    std::fs::create_dir_all(&directory).unwrap();
    let path = directory.join("volume.img");
    for (sector, cluster) in [
        (512, 512),
        (512, 4096),
        (512, 65536),
        (512, 131_072),
        (512, 2 << 20),
        (1024, 1024),
        (2048, 4096),
        (4096, 4096),
        (4096, 2 << 20),
    ] {
        let size = (cluster * 40).max(8 << 20);
        let file = std::fs::File::create(&path).unwrap();
        file.set_len(size as u64).unwrap();
        drop(file);
        let mkntfs = std::process::Command::new("mkntfs")
            .args(["-F", "-Q", "-q", "-s", &sector.to_string()])
            .args(["-c", &cluster.to_string()])
            .arg(&path)
            .output();
        match mkntfs {
            Ok(output) => assert!(output.status.success(), "{output:?}"),
            Err(_) => {
                eprintln!("mkntfs is not installed, skipping");
                break;
            }
        }
        let bytes = std::fs::read(&path).unwrap();
        let tree = scan_quietly(&Image { bytes, sector }).unwrap();
        let context = format!("sector {sector}, cluster {cluster}");
        let system = DIR | SYSTEM | HIDDEN;
        assert_eq!(facts(&tree, "$Extend"), Some((system, 0, 0)), "{context}");
        let (_, _, table) = facts(&tree, "$MFT").unwrap();
        assert!(table >= 27 * 1024, "{context}");
        assert_eq!(facts(&tree, "$BadClus").unwrap().1, 0, "{context}");
        assert_eq!(facts(&tree, "$Boot").unwrap().2, 8192, "{context}");
        let used = tree.size(NodeId::ROOT, SizeMetric::Allocated);
        assert!(used <= size as u64, "{context}");
    }
    std::fs::remove_dir_all(&directory).unwrap();
}

const RECORD: usize = 1024;
const CLUSTER: usize = 512;
const UNIX_EPOCH: u64 = 116_444_736_000_000_000;

/// Assembles one file record attribute by attribute.
#[derive(Clone)]
struct Record {
    number: u32,
    sequence: u16,
    flags: u16,
    base: u64,
    attributes: Vec<u8>,
}

fn reference(record: u32, sequence: u16) -> u64 {
    u64::from(record) | u64::from(sequence) << 48
}

fn put(bytes: &mut [u8], offset: usize, value: &[u8]) {
    bytes[offset..offset + value.len()].copy_from_slice(value);
}

/// Encodes (start cluster or hole, length) pairs.
fn encode_runs(runs: &[(Option<u32>, u32)]) -> Vec<u8> {
    let mut bytes = Vec::new();
    let mut previous = 0;
    for &(start, len) in runs {
        bytes.push(if start.is_some() { 0x44 } else { 0x04 });
        bytes.extend(len.to_le_bytes());
        if let Some(start) = start {
            bytes.extend((start as i32 - previous).to_le_bytes());
            previous = start as i32;
        }
    }
    bytes.push(0);
    bytes
}

impl Record {
    fn new(number: u32) -> Self {
        Self {
            number,
            sequence: 1,
            flags: 1,
            base: 0,
            attributes: Vec::new(),
        }
    }

    fn file(number: u32, parent: u32, name: &str) -> Self {
        Self::new(number).name(reference(parent, 1), name)
    }

    fn folder(number: u32, parent: u32, name: &str) -> Self {
        let mut record = Self::file(number, parent, name);
        record.flags = 3;
        record
    }

    fn extension(number: u32, base: u64) -> Self {
        let mut record = Self::new(number);
        record.base = base;
        record
    }

    fn attribute(mut self, kind: u32, name: &str, flags: u16, fields: &[u8], tail: &[u8]) -> Self {
        let name: Vec<u8> = name.encode_utf16().flat_map(u16::to_le_bytes).collect();
        let name_start = 16 + fields.len();
        let tail_start = (name_start + name.len()).next_multiple_of(8);
        let mut bytes = vec![0; (tail_start + tail.len()).next_multiple_of(8)];
        let len = bytes.len() as u32;
        put(&mut bytes, 0, &kind.to_le_bytes());
        put(&mut bytes, 4, &len.to_le_bytes());
        bytes[8] = u8::from(fields.len() > 8);
        bytes[9] = (name.len() / 2) as u8;
        put(&mut bytes, 10, &(name_start as u16).to_le_bytes());
        put(&mut bytes, 12, &flags.to_le_bytes());
        put(&mut bytes, 16, fields);
        put(&mut bytes, name_start, &name);
        put(&mut bytes, tail_start, tail);
        let pointer = if fields.len() > 8 { 0x20 } else { 0x14 };
        put(&mut bytes, pointer, &(tail_start as u16).to_le_bytes());
        self.attributes.extend(bytes);
        self
    }

    fn resident(self, kind: u32, name: &str, value: &[u8]) -> Self {
        let mut fields = [0; 8];
        put(&mut fields, 0, &(value.len() as u32).to_le_bytes());
        self.attribute(kind, name, 0, &fields, value)
    }

    /// `total` is the size on disk recorded for sparse and compressed streams.
    fn stream(
        self,
        name: &str,
        vcn: u64,
        (allocated, logical, total): (u64, u64, Option<u64>),
        runs: &[(Option<u32>, u32)],
    ) -> Self {
        self.non_resident(0x80, name, vcn, (allocated, logical, total), runs)
    }

    fn non_resident(
        self,
        kind: u32,
        name: &str,
        vcn: u64,
        (allocated, logical, total): (u64, u64, Option<u64>),
        runs: &[(Option<u32>, u32)],
    ) -> Self {
        let mut fields = vec![0; if total.is_some() { 0x38 } else { 0x30 }];
        put(&mut fields, 0x00, &vcn.to_le_bytes());
        put(&mut fields, 0x18, &allocated.to_le_bytes());
        put(&mut fields, 0x20, &logical.to_le_bytes());
        put(&mut fields, 0x28, &logical.to_le_bytes());
        if let Some(total) = total {
            put(&mut fields, 0x30, &total.to_le_bytes());
        }
        let flags = if total.is_some() { 0x8000 } else { 0 };
        self.attribute(kind, name, flags, &fields, &encode_runs(runs))
    }

    /// An ordinary stream of `size` bytes whose runs are irrelevant.
    fn data(self, size: u64) -> Self {
        let allocated = size.next_multiple_of(CLUSTER as u64);
        self.stream("", 0, (allocated, size, None), &[(Some(1), 1)])
    }

    fn name(self, parent: u64, name: &str) -> Self {
        let units: Vec<_> = name.encode_utf16().collect();
        self.raw_name(parent, &units, 1)
    }

    fn raw_name(self, parent: u64, name: &[u16], namespace: u8) -> Self {
        let mut value = vec![0; 0x42];
        put(&mut value, 0, &parent.to_le_bytes());
        value[0x40] = name.len() as u8;
        value[0x41] = namespace;
        value.extend(name.iter().flat_map(|unit| unit.to_le_bytes()));
        self.resident(0x30, "", &value)
    }

    fn information(self, seconds: u64, attributes: u32) -> Self {
        let mut value = [0; 0x30];
        let ticks = UNIX_EPOCH + seconds * 10_000_000;
        put(&mut value, 0x08, &ticks.to_le_bytes());
        put(&mut value, 0x20, &attributes.to_le_bytes());
        self.resident(0x10, "", &value)
    }

    fn reparse(self, tag: u32) -> Self {
        let mut value = tag.to_le_bytes().to_vec();
        value.extend([4, 0, 0, 0, 1, 2, 3, 4]);
        self.resident(0xC0, "", &value)
    }

    fn encode(&self) -> Vec<u8> {
        let mut bytes = vec![0; RECORD];
        put(&mut bytes, 0, b"FILE\x30\0\x03\0");
        put(&mut bytes, 0x10, &self.sequence.to_le_bytes());
        put(&mut bytes, 0x14, &[0x38, 0]);
        put(&mut bytes, 0x16, &self.flags.to_le_bytes());
        let used = 0x38 + self.attributes.len() + 8;
        assert!(used <= RECORD - 2, "record {} is too long", self.number);
        put(&mut bytes, 0x18, &(used as u32).to_le_bytes());
        put(&mut bytes, 0x1C, &(RECORD as u32).to_le_bytes());
        put(&mut bytes, 0x20, &self.base.to_le_bytes());
        put(&mut bytes, 0x38, &self.attributes);
        put(&mut bytes, used - 8, &[0xFF; 4]);
        put(&mut bytes, 0x30, &0xABCDu16.to_le_bytes());
        for (saved, end) in [(0x32, 510), (0x34, 1022)] {
            bytes.copy_within(end..end + 2, saved);
            put(&mut bytes, end, &0xABCDu16.to_le_bytes());
        }
        bytes
    }
}

const MFT_CLUSTER: usize = 64;

/// A volume of 512-byte clusters whose MFT is laid out in the given runs.
fn volume_with_runs(runs: &[(u32, u32)], records: &[Record]) -> Image {
    let clusters = runs.iter().map(|&(start, len)| start + len).max().unwrap() as usize;
    let mut bytes = vec![0; clusters * CLUSTER];
    put(&mut bytes, 3, b"NTFS    ");
    put(&mut bytes, 0x0B, &[0, 2, 1]);
    put(&mut bytes, 0x28, &(clusters as u64).to_le_bytes());
    put(&mut bytes, 0x30, &(runs[0].0 as u64).to_le_bytes());
    put(&mut bytes, 0x38, &16u64.to_le_bytes());
    bytes[0x40] = -10i8 as u8;
    put(&mut bytes, 510, &[0x55, 0xAA]);
    let position = |vcn: u32| {
        let mut skipped = 0;
        for &(start, len) in runs {
            if vcn < skipped + len {
                return (start + vcn - skipped) as usize * CLUSTER;
            }
            skipped += len;
        }
        panic!("record outside the MFT");
    };
    for record in records {
        for (half, data) in record.encode().chunks(CLUSTER).enumerate() {
            let target = position(record.number * 2 + half as u32);
            put(&mut bytes, target, data);
        }
    }
    let zero = records.iter().find(|record| record.number == 0).unwrap();
    put(&mut bytes, 16 * CLUSTER, &zero.encode());
    Image { bytes, sector: 512 }
}

/// A volume holding `records` in addition to the MFT and the root folder.
fn volume(records: impl IntoIterator<Item = Record>) -> Image {
    let mut records: Vec<_> = records.into_iter().collect();
    let count = 1 + records
        .iter()
        .map(|record| record.number)
        .max()
        .unwrap_or(0)
        .max(5);
    let size = u64::from(count) * RECORD as u64;
    let run = (MFT_CLUSTER as u32, count * 2);
    let table =
        Record::file(0, 5, "$MFT").stream("", 0, (size, size, None), &[(Some(run.0), run.1)]);
    records.push(table);
    records.push(Record::folder(5, 5, "."));
    // Sizes in these tests need not fit the volume, but may not exceed what it claims to hold.
    let mut image = volume_with_runs(&[run], &records);
    put(&mut image.bytes, 0x28, &(1u64 << 30).to_le_bytes());
    image
}

fn tree_of(records: impl IntoIterator<Item = Record>) -> Tree {
    scan_quietly(&volume(records)).unwrap()
}

#[test]
fn sums_all_streams_but_reports_the_length_of_the_unnamed_one() {
    let tree = tree_of([
        Record::file(30, 5, "plain").data(1000),
        Record::file(31, 5, "resident").resident(0x80, "", b"tiny"),
        Record::file(32, 5, "streams")
            .data(700)
            .stream("one", 0, (4096, 4000, None), &[(Some(9), 8)])
            .resident(0x80, "two", b"resident"),
        Record::file(33, 5, "sparse").stream("", 0, (1 << 20, 1 << 20, Some(2048)), &[(None, 9)]),
        Record::file(34, 5, "wof")
            .stream("", 0, (1 << 20, 1 << 20, Some(0)), &[(None, 2048)])
            .stream("WofCompressedData", 0, (3072, 3000, None), &[(Some(9), 6)])
            .reparse(0x8000_0017),
        // Later pieces of a stream repeat no sizes worth trusting.
        Record::file(35, 5, "piece").stream("", 100, (999_424, 999_424, None), &[(Some(9), 1)]),
        Record::file(36, 5, "absurd").stream("", 0, (1 << 60, 1 << 63, None), &[(Some(9), 1)]),
        Record::folder(37, 5, "folder").stream("hidden", 0, (4096, 4000, None), &[(Some(9), 8)]),
    ]);
    assert_eq!(facts(&tree, "plain"), Some((0, 1024, 1000)));
    assert_eq!(facts(&tree, "resident"), Some((0, 0, 4)));
    assert_eq!(facts(&tree, "streams"), Some((0, 1024 + 4096, 700)));
    assert_eq!(facts(&tree, "sparse"), Some((0, 2048, 1 << 20)));
    assert_eq!(facts(&tree, "wof"), Some((0, 3072, 1 << 20)));
    assert_eq!(facts(&tree, "piece"), Some((0, 0, 0)));
    assert_eq!(facts(&tree, "absurd"), Some((0, 0, 0)));
    assert_eq!(facts(&tree, "folder"), Some((DIR, 0, 0)));
}

#[test]
fn extension_records_complete_their_base_record() {
    let tree = tree_of([
        Record::folder(30, 5, "a"),
        Record::folder(31, 5, "b"),
        // Extensions may come before or after their base record.
        Record::extension(32, reference(33, 1))
            .name(reference(31, 1), "second")
            .data(2000),
        Record::file(33, 30, "first").information(77, 0x2),
        Record::extension(34, reference(33, 1)).stream("named", 0, (512, 1, None), &[(Some(9), 1)]),
        Record::extension(35, reference(33, 9))
            .name(reference(31, 1), "stale")
            .data(4000),
        Record::extension(36, reference(900, 1)).data(4000),
        Record::file(37, 5, "link"),
        Record::extension(38, reference(37, 1)).reparse(0xA000_000C),
    ]);
    assert_eq!(facts(&tree, "a\\first"), Some((HIDDEN, 2048 + 512, 2000)));
    assert_eq!(facts(&tree, "b\\second"), Some((HIDDEN | HARDLINK, 0, 0)));
    assert_eq!(facts(&tree, "b\\stale"), None);
    assert_eq!(facts(&tree, "link"), Some((REPARSE, 0, 0)));
    assert_eq!(facts(&tree, "[Orphaned files]"), None);
    let id = tree.find("X:\\a\\first").unwrap();
    assert_eq!(tree.modified(id), Some(77));
}

#[test]
fn the_first_name_by_folder_and_order_carries_the_size() {
    let tree = tree_of([
        Record::folder(40, 5, "early"),
        Record::folder(41, 5, "late"),
        Record::file(42, 41, "a")
            .name(reference(40, 1), "z")
            .name(reference(40, 1), "y")
            .raw_name(reference(40, 1), &[0x41, 0x7E, 0x31], 2)
            // A name in a folder that no longer exists cannot carry anything.
            .name(reference(30, 1), "lost")
            .data(1024),
    ]);
    assert_eq!(facts(&tree, "early\\y"), Some((0, 1024, 1024)));
    assert_eq!(facts(&tree, "early\\z"), Some((HARDLINK, 0, 0)));
    assert_eq!(facts(&tree, "late\\a"), Some((HARDLINK, 0, 0)));
    assert_eq!(facts(&tree, "early\\A~1"), None);
    assert_eq!(facts(&tree, "early"), Some((DIR, 1024, 1024)));
}

#[test]
fn a_walked_folder_is_matched_with_the_table() {
    struct Folder;
    impl Lister for Folder {
        fn list(&mut self, _: &str, batch: &mut Batch, ids: &mut Vec<u64>) -> io::Result<()> {
            // The second one is a new file that took the place of a deleted one.
            for (name, sequence) in [("same", 7), ("reused", 8)] {
                batch.push(name, 0, 1024, 1024, 0);
                ids.push(reference(42, sequence));
            }
            Ok(())
        }
    }
    let mut file = Record::file(42, 40, "a")
        .name(reference(41, 1), "same")
        .data(1024);
    file.sequence = 7;
    let mut tree = tree_of([
        Record::folder(40, 5, "early"),
        Record::folder(41, 5, "late"),
        file,
    ]);
    assert_eq!(facts(&tree, "late\\same"), Some((HARDLINK, 0, 0)));
    let fresh = walk("X:\\late", 1, &Progress::default(), || Folder).unwrap();
    tree.graft(tree.find("X:\\late").unwrap(), &fresh);
    assert_eq!(facts(&tree, "early\\a"), Some((0, 1024, 1024)));
    assert_eq!(facts(&tree, "late\\same"), Some((HARDLINK, 0, 0)));
    assert_eq!(facts(&tree, "late\\reused"), Some((0, 1024, 1024)));
    tree.remove(tree.find("X:\\early").unwrap());
    assert_eq!(facts(&tree, "late\\same"), Some((0, 1024, 1024)));
    assert_eq!(facts(&tree, "late"), Some((DIR, 2048, 2048)));
}

#[test]
fn lost_files_with_content_are_gathered_in_one_folder() {
    let mut deleted = Record::folder(33, 5, "deleted");
    deleted.flags = 2;
    let tree = tree_of([
        Record::file(30, 900, "missing parent").data(512),
        Record::file(31, 900, "empty"),
        Record::new(32).name(reference(5, 7), "stale").data(512),
        deleted,
        Record::file(34, 33, "in deleted").resident(0x80, "", b"abc"),
        Record::folder(35, 36, "loop a"),
        Record::folder(36, 35, "loop b"),
        Record::file(37, 36, "in loop")
            .name(reference(35, 1), "again")
            .data(512),
        Record::folder(38, 38, "own parent"),
        Record::file(39, 30, "in a file").data(512),
        Record::folder(40, 5, "junction").reparse(0xA000_0003),
        Record::file(41, 40, "in junction").data(512),
        Record::new(42).data(512),
        Record::file(43, 5, "kept").data(512),
    ]);
    let mut found = items(&tree);
    found.retain(|path, _| path.starts_with('['));
    let names: Vec<_> = found
        .keys()
        .map(|path| path.trim_start_matches("[Orphaned files]"))
        .collect();
    assert_eq!(
        names,
        [
            "",
            "/[Record 42]",
            "/in a file",
            "/in deleted",
            "/in junction",
            "/in loop",
            "/missing parent",
            "/stale"
        ]
    );
    assert_eq!(
        facts(&tree, "[Orphaned files]"),
        Some((DIR | SYSTEM | LOSSY_NAME, 6 * 512, 6 * 512 + 3))
    );
    assert_eq!(facts(&tree, "kept"), Some((0, 512, 512)));
    assert_eq!(facts(&tree, "junction"), Some((DIR | REPARSE, 0, 0)));
    assert_eq!(facts(&tree, "loop a"), None);
}

#[test]
fn attributes_and_reparse_tags_become_flags() {
    let lone = [0x61, 0xD83D, 0x62];
    let tree = tree_of([
        Record::file(30, 5, "system").information(0, 0x4),
        Record::file(31, 5, "compressed").information(0, 0x800),
        Record::file(32, 5, "offline").information(0, 0x1000),
        Record::file(33, 5, "on open").information(0, 0x4_0000),
        Record::file(34, 5, "on access").information(0, 0x40_0000),
        Record::file(35, 5, "symlink")
            .data(512)
            .reparse(0xA000_000C),
        Record::folder(36, 5, "cloud").reparse(0x9000_601A),
        Record::file(37, 36, "inside").data(512),
        Record::file(38, 5, "dedup").data(512).reparse(0x8000_0013),
        Record::new(39)
            .raw_name(reference(5, 1), &lone, 0)
            .data(512),
        Record::file(40, 5, "..").data(512),
    ]);
    for (path, flags) in [
        ("system", SYSTEM),
        ("compressed", COMPRESSED),
        ("offline", CLOUD),
        ("on open", CLOUD),
        ("on access", CLOUD),
        ("symlink", REPARSE),
    ] {
        assert_eq!(facts(&tree, path), Some((flags, 0, 0)), "{path}");
    }
    assert_eq!(facts(&tree, "cloud"), Some((DIR, 512, 512)));
    assert_eq!(facts(&tree, "dedup"), Some((0, 512, 512)));
    assert_eq!(facts(&tree, "a\u{FFFD}b"), Some((LOSSY_NAME, 512, 512)));
    assert_eq!(facts(&tree, ".."), Some((LOSSY_NAME, 512, 512)));
}

#[test]
fn system_files_count_only_the_clusters_they_hold() {
    let whole = 1 << 30;
    let tree = tree_of([
        Record::file(8, 5, "$BadClus")
            .resident(0x80, "", b"")
            .stream(
                "$Bad",
                0,
                (whole, whole, None),
                &[(None, 5000), (Some(9), 2)],
            ),
        Record::folder(11, 5, "$Extend"),
        Record::file(30, 11, "$UsnJrnl").stream(
            "$J",
            0,
            (whole, whole, Some(8192)),
            &[(None, 5000), (Some(9), 16)],
        ),
    ]);
    let system = SYSTEM | HIDDEN;
    assert_eq!(facts(&tree, "$BadClus"), Some((system, 1024, 0)));
    assert_eq!(facts(&tree, "$Extend"), Some((system | DIR, 8192, 0)));
    assert_eq!(facts(&tree, "$Extend\\$UsnJrnl"), Some((system, 8192, 0)));
    assert_eq!(facts(&tree, "$MFT"), Some((system, 31 * 1024, 31 * 1024)));
}

/// An MFT in five runs, described by record 0 and two extension records.
fn fragmented_volume(list_is_resident: bool, last_vcn: u64) -> Image {
    let runs = [(200, 41), (100, 7), (300, 30), (64, 13), (400, 9)];
    let size = 50 * RECORD as u64;
    let entry = |vcn: u64, holder: u32| {
        let mut entry = [0; 0x20];
        put(&mut entry, 0, &[0x80, 0, 0, 0, 0x20, 0]);
        put(&mut entry, 8, &vcn.to_le_bytes());
        put(&mut entry, 0x10, &reference(holder, 1).to_le_bytes());
        entry
    };
    // The order of entries is not relied upon.
    let list = [entry(0, 0), entry(last_vcn, 21), entry(48, 20)].concat();
    let head = [(Some(200), 41), (Some(100), 7)];
    let mut table = Record::file(0, 5, "$MFT").stream("", 0, (size, size, None), &head);
    table = if list_is_resident {
        table.resident(0x20, "", &list)
    } else {
        let len = list.len() as u64;
        table.non_resident(0x20, "", 0, (512, len, None), &[(Some(50), 1)])
    };
    let mut records = vec![
        table,
        Record::folder(5, 5, "."),
        Record::extension(20, reference(0, 1)).stream("", 48, (0, 0, None), &[(Some(300), 30)]),
        Record::extension(21, reference(0, 1)).stream(
            "",
            78,
            (0, 0, None),
            &[(Some(64), 13), (Some(400), 9)],
        ),
    ];
    records.extend((22..50).map(|number| Record::file(number, 5, &format!("f{number}")).data(1)));
    let mut image = volume_with_runs(&runs, &records);
    put(&mut image.bytes, 50 * CLUSTER, &list);
    image
}

#[test]
fn follows_an_mft_scattered_over_extension_records() {
    for list_is_resident in [true, false] {
        let tree = scan_quietly(&fragmented_volume(list_is_resident, 78)).unwrap();
        assert_eq!(tree.file_count(NodeId::ROOT), 29);
        assert_eq!(facts(&tree, "f49"), Some((0, 512, 1)));
        let result = scan_quietly(&fragmented_volume(list_is_resident, 79));
        assert!(matches!(result, Err(ScanError::Unsupported(_))));
    }
}

#[test]
fn large_tables_are_parsed_in_parallel_without_losing_order() {
    const FOLDERS: u32 = 40;
    const FILES: u32 = 12_000;
    let folders = (0..FOLDERS).map(|n| Record::folder(30 + n, 5, &format!("d{n}")));
    let files = (0..FILES).map(|n| {
        Record::file(100 + n, 30 + n % FOLDERS, &format!("file {n}.txt")).data(u64::from(n) + 1)
    });
    let tree = tree_of(folders.chain(files));
    assert_eq!(tree.dir_count(NodeId::ROOT), FOLDERS);
    assert_eq!(tree.file_count(NodeId::ROOT), FILES + 1);
    for n in [0, 1, 4_055, 8_191, FILES - 1] {
        let path = format!("d{}\\file {n}.txt", n % FOLDERS);
        let size = u64::from(n) + 1;
        let expected = (0, size.next_multiple_of(512), size);
        assert_eq!(facts(&tree, &path), Some(expected));
    }
}

#[test]
fn falls_back_to_the_mirror_and_reports_failures() {
    let files = || [Record::file(30, 5, "file").data(512)];
    let mut image = volume(files());
    image.bytes[MFT_CLUSTER * CLUSTER] = b'X';
    let tree = scan_quietly(&image).unwrap();
    assert!(facts(&tree, "file").is_some());

    image.bytes[16 * CLUSTER] = b'X';
    let result = scan_quietly(&image);
    assert!(matches!(result, Err(ScanError::Unsupported(_))));

    let mut image = volume(files());
    let root = (MFT_CLUSTER * CLUSTER) + 5 * RECORD;
    image.bytes[root + 0x16] = 0;
    let result = scan_quietly(&image);
    assert!(matches!(result, Err(ScanError::Unsupported(_))));

    let mut image = volume(files());
    image.bytes.truncate(image.bytes.len() - 512);
    let progress = Progress::default();
    let result = scan(&image, "X:\\", &progress);
    assert!(matches!(result, Err(ScanError::Root(_))));
    assert_eq!(progress.files.load(Ordering::Relaxed), 0);

    let empty = Image {
        bytes: vec![0; 8192],
        sector: 512,
    };
    let result = scan_quietly(&empty);
    assert!(matches!(result, Err(ScanError::Unsupported(_))));

    let progress = Progress::default();
    progress.cancel();
    let result = scan(&volume(files()), "X:\\", &progress);
    assert!(matches!(result, Err(ScanError::Cancelled)));
}

/// Small deterministic generator (SplitMix64).
struct Random(u64);

impl Random {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut mixed = self.0;
        mixed = (mixed ^ (mixed >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        mixed = (mixed ^ (mixed >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        mixed ^ (mixed >> 31)
    }

    fn below(&mut self, limit: usize) -> usize {
        (self.next() % limit as u64) as usize
    }
}

/// Damages the areas a scan depends on, over and over; any outcome but a crash is fine.
fn survive_mutations(mut image: Image, table: std::ops::Range<usize>, rounds: usize) {
    const EXTREMES: [u64; 8] = [
        0,
        1,
        0x7F,
        0xFFFF,
        0x7FFF_FFFF,
        0xFFFF_FFFF,
        0x7FFF_FFFF_FFFF_FFFF,
        u64::MAX,
    ];
    let pristine = image.bytes.clone();
    let mut random = Random(0x5EED);
    let mut survivors = 0;
    for round in 0..rounds {
        let mut touched = Vec::new();
        for _ in 0..1 + random.below(12) {
            let start = match random.below(10) {
                0 => random.below(0x48),
                // Record 0 decides where everything else is.
                1 | 2 => table.start + random.below(RECORD),
                _ => table.start + random.below(table.len()),
            };
            let len = [1, 1, 2, 4, 8, 512][random.below(6)];
            let start = start - start % len;
            let target = start..start + len;
            match random.below(3) {
                0 if len <= 8 => {
                    let value = EXTREMES[random.below(EXTREMES.len())].to_le_bytes();
                    put(&mut image.bytes, start, &value[..len]);
                }
                1 => {
                    let from = table.start + random.below(table.len() / 512) * 512;
                    image.bytes.copy_within(from..from + len, start);
                }
                _ => {
                    for byte in &mut image.bytes[target.clone()] {
                        *byte = random.next() as u8;
                    }
                }
            }
            touched.push(target);
        }
        if let Ok(tree) = scan_quietly(&image) {
            survivors += 1;
            // Every node must be reachable and every total consistent.
            assert_eq!(
                tree.descendants(NodeId::ROOT).count(),
                tree.len(),
                "{round}"
            );
        }
        for range in touched {
            image.bytes[range.clone()].copy_from_slice(&pristine[range]);
        }
    }
    assert!(image.bytes == pristine);
    assert!(
        survivors > rounds / 10,
        "only {survivors} scans got anywhere"
    );
}

#[test]
fn damaged_real_volumes_never_crash_the_scanner() {
    survive_mutations(real_image(), 0x4000..0x4000 + 112 * RECORD, 4000);
}

#[test]
fn damaged_scattered_tables_never_crash_the_scanner() {
    survive_mutations(
        fragmented_volume(false, 78),
        50 * CLUSTER..409 * CLUSTER,
        4000,
    );
}
