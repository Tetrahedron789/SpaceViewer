//! Boils file records down to what the tree needs.

use super::Volume;
use super::boot::Geometry;
use super::mft::{ALIGN, AlignedBuffer};
use super::record::{
    Attribute, DATA, FILE_NAME, FileRecord, REPARSE_POINT, Reference, STANDARD_INFORMATION, u32_at,
    u64_at,
};
use crate::tree::flags;

const BAD_CLUSTERS_RECORD: u32 = 8;

const NAMESPACE_DOS: u8 = 2;

const TAG_MOUNT_POINT: u32 = 0xA000_0003;
const TAG_SYMLINK: u32 = 0xA000_000C;

const FILE_ATTRIBUTE_HIDDEN: u32 = 0x2;
const FILE_ATTRIBUTE_SYSTEM: u32 = 0x4;
const FILE_ATTRIBUTE_COMPRESSED: u32 = 0x800;
const FILE_ATTRIBUTE_OFFLINE: u32 = 0x1000;
const FILE_ATTRIBUTE_RECALL_ON_OPEN: u32 = 0x4_0000;
const FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS: u32 = 0x40_0000;

/// A file or folder. Slots of the MFT without a usable base record are left at the default.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Record {
    pub allocated: u64,
    pub logical: u64,
    pub modified: u32,
    pub sequence: u16,
    /// Flags for the tree, [`flags`].
    pub flags: u16,
    /// Number of names that lead to an existing folder, saturating.
    pub links: u16,
    pub in_use: bool,
    /// Already part of the tree under construction.
    pub placed: bool,
}

impl Record {
    pub fn is_dir(&self) -> bool {
        self.flags & flags::DIR != 0
    }

    pub fn accepts(&self, sequence: u16) -> bool {
        self.in_use && (sequence == 0 || sequence == self.sequence)
    }
}

/// One name of a file or folder.
#[derive(Clone, Copy, Debug)]
pub(super) struct Link {
    pub owner: Reference,
    pub parent: Reference,
    /// Byte position in the shared name buffer.
    pub name_start: u32,
    pub name_len: u16,
    pub is_lossy: bool,
}

/// What an extension record adds to its base record.
#[derive(Clone, Copy, Debug)]
pub(super) struct Extension {
    pub owner: Reference,
    pub allocated: u64,
    pub logical: u64,
    pub flags: u16,
}

/// Everything found in one consecutive stretch of the MFT.
#[derive(Debug, Default)]
pub(super) struct Chunk {
    /// One entry per slot.
    pub records: Vec<Record>,
    pub extensions: Vec<Extension>,
    pub links: Vec<Link>,
    pub names: String,
}

impl Chunk {
    /// Files, folders and allocated bytes.
    pub fn totals(&self) -> (u64, u64, u64) {
        let (mut files, mut folders, mut bytes) = (0, 0, 0u64);
        for record in self.records.iter().filter(|record| record.in_use) {
            if record.is_dir() {
                folders += 1;
            } else {
                files += 1;
                bytes = bytes.saturating_add(record.allocated);
            }
        }
        for extension in &self.extensions {
            bytes = bytes.saturating_add(extension.allocated);
        }
        (files, folders, bytes)
    }
}

/// Parses consecutive records, the first of which has number `first`.
pub(super) fn parse_chunk(
    volume: &impl Volume,
    geometry: &Geometry,
    bytes: &mut [u8],
    first: u32,
) -> Chunk {
    let slots = bytes.len() / geometry.record_size;
    let mut chunk = Chunk {
        records: vec![Record::default(); slots],
        ..Chunk::default()
    };
    for (slot, bytes) in bytes.chunks_exact_mut(geometry.record_size).enumerate() {
        let Some(record) = FileRecord::open(bytes) else {
            continue;
        };
        let owner = record.base.unwrap_or(Reference {
            record: first + slot as u32,
            sequence: record.sequence,
        });
        let mut found = Contents::default();
        for attribute in record.attributes() {
            match attribute.kind {
                STANDARD_INFORMATION => found.read_information(attribute),
                FILE_NAME => chunk.read_name(attribute, owner),
                DATA => found.read_stream(attribute, owner.record, geometry),
                REPARSE_POINT if leads_elsewhere(volume, geometry, attribute) => {
                    found.flags |= flags::REPARSE;
                }
                _ => {}
            }
        }
        if record.base.is_some() {
            if (found.allocated, found.logical, found.flags) != (0, 0, 0) {
                chunk.extensions.push(Extension {
                    owner,
                    allocated: found.allocated,
                    logical: found.logical,
                    flags: found.flags,
                });
            }
        } else {
            chunk.records[slot] = Record {
                allocated: found.allocated,
                logical: found.logical,
                modified: found.modified,
                sequence: record.sequence,
                flags: found.flags | if record.is_dir { flags::DIR } else { 0 },
                links: 0,
                in_use: true,
                placed: false,
            };
        }
    }
    chunk
}

#[derive(Default)]
struct Contents {
    allocated: u64,
    logical: u64,
    modified: u32,
    flags: u16,
}

impl Contents {
    fn read_information(&mut self, attribute: Attribute) {
        let Some(value) = attribute.value() else {
            return;
        };
        self.modified = u64_at(value, 0x08).map_or(0, unix_seconds);
        let attributes = u32_at(value, 0x20).unwrap_or(0);
        const CLOUD: u32 = FILE_ATTRIBUTE_OFFLINE
            | FILE_ATTRIBUTE_RECALL_ON_OPEN
            | FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS;
        for (mask, flag) in [
            (FILE_ATTRIBUTE_HIDDEN, flags::HIDDEN),
            (FILE_ATTRIBUTE_SYSTEM, flags::SYSTEM),
            (FILE_ATTRIBUTE_COMPRESSED, flags::COMPRESSED),
            (CLOUD, flags::CLOUD),
        ] {
            if attributes & mask != 0 {
                self.flags |= flag;
            }
        }
    }

    fn read_stream(&mut self, attribute: Attribute, owner: u32, geometry: &Geometry) {
        let (allocated, logical) = if let Some(value) = attribute.value() {
            (0, value.len() as u64)
        } else if owner == BAD_CLUSTERS_RECORD {
            // $Bad claims the whole volume without being marked as sparse.
            (held_clusters(attribute, geometry), 0)
        } else if attribute.lowest_vcn() == Some(0) {
            let allocated = attribute
                .allocated()
                .filter(|&allocated| allocated <= geometry.volume_bytes());
            (allocated.unwrap_or(0), attribute.data_size().unwrap_or(0))
        } else {
            return;
        };
        self.allocated = self.allocated.saturating_add(allocated);
        if attribute.is_unnamed() {
            self.logical = self.logical.saturating_add(logical);
        }
    }
}

fn held_clusters(attribute: Attribute, geometry: &Geometry) -> u64 {
    let runs = attribute.runs(geometry.clusters).unwrap_or_default();
    let clusters = runs
        .iter()
        .filter(|run| run.cluster.is_some())
        .fold(0u64, |sum, run| sum.saturating_add(run.len));
    clusters.min(geometry.clusters) * geometry.cluster_size
}

/// Whether a reparse point is a link; other kinds decorate ordinary files and folders.
fn leads_elsewhere(volume: &impl Volume, geometry: &Geometry, attribute: Attribute) -> bool {
    let tag = match attribute.value() {
        Some(value) => u32_at(value, 0),
        None if attribute.lowest_vcn() == Some(0) => {
            // Long link targets are moved out of the record.
            let first = attribute
                .runs(geometry.clusters)
                .and_then(|runs| runs.first()?.cluster);
            first.and_then(|cluster| {
                let len = geometry.cluster_size.min(ALIGN as u64) as usize;
                let mut buffer = AlignedBuffer::new(len);
                let bytes = buffer.slice_mut(len);
                volume
                    .read_at(cluster * geometry.cluster_size, bytes)
                    .ok()?;
                u32_at(bytes, 0)
            })
        }
        None => None,
    };
    matches!(tag, Some(TAG_SYMLINK | TAG_MOUNT_POINT))
}

impl Chunk {
    fn read_name(&mut self, attribute: Attribute, owner: Reference) {
        let Some(value) = attribute.value() else {
            return;
        };
        let (Some(parent), Some(&[units, namespace])) = (
            u64_at(value, 0).and_then(Reference::new),
            value.get(0x40..0x42).and_then(<[u8]>::first_chunk),
        ) else {
            return;
        };
        let Some(name) = value[0x42..].get(..2 * usize::from(units)) else {
            return;
        };
        if namespace == NAMESPACE_DOS {
            return;
        }
        let start = self.names.len();
        let is_lossy = push_name(&mut self.names, name);
        // A chunk of records is far too small to overflow either of these.
        let name_len = (self.names.len() - start) as u16;
        self.links.push(Link {
            owner,
            parent,
            name_start: start as u32,
            name_len,
            is_lossy,
        });
    }
}

/// Appends a UTF-16LE name; returns whether the result cannot be used in a path.
fn push_name(names: &mut String, utf16: &[u8]) -> bool {
    let start = names.len();
    let units = utf16.chunks_exact(2);
    let mut is_lossy = false;
    names.extend(
        char::decode_utf16(units.map(|unit| u16::from_le_bytes([unit[0], unit[1]]))).map(|unit| {
            unit.unwrap_or_else(|_| {
                is_lossy = true;
                char::REPLACEMENT_CHARACTER
            })
        }),
    );
    let name = &names[start..];
    // Damaged or foreign volumes may hold names that would make a path point somewhere else.
    is_lossy
        || matches!(name, "" | "." | "..")
        || name
            .bytes()
            .any(|byte| matches!(byte, b'\\' | b'/' | b':' | 0))
}

/// Converts 100 ns ticks since 1601, giving zero for times outside the tree's range.
fn unix_seconds(ticks: u64) -> u32 {
    const EPOCH_DIFFERENCE: u64 = 11_644_473_600;
    (ticks / 10_000_000)
        .checked_sub(EPOCH_DIFFERENCE)
        .and_then(|seconds| u32::try_from(seconds).ok())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn name(units: &[u16]) -> (String, bool) {
        let bytes: Vec<u8> = units.iter().flat_map(|unit| unit.to_le_bytes()).collect();
        let mut names = String::from("x");
        let is_lossy = push_name(&mut names, &bytes);
        (names.split_off(1), is_lossy)
    }

    #[test]
    fn names_keep_unicode_and_flag_what_cannot_be_a_path() {
        let encode = |text: &str| text.encode_utf16().collect::<Vec<_>>();
        for good in ["a.txt", "Grüße", "日本語", "😀.png", "...", "a b"] {
            assert_eq!(name(&encode(good)), (good.to_owned(), false));
        }
        for bad in ["", ".", "..", "a\\b", "a/b", "a:b", "a\0"] {
            assert_eq!(name(&encode(bad)), (bad.to_owned(), true));
        }
        assert_eq!(name(&[0x61, 0xD800, 0x62]), ("a\u{FFFD}b".to_owned(), true));
        assert_eq!(name(&[0xDC00]), ("\u{FFFD}".to_owned(), true));
    }

    #[test]
    fn times_outside_the_range_are_unknown() {
        let ticks = |seconds: u64| (seconds + 11_644_473_600) * 10_000_000;
        assert_eq!(unix_seconds(ticks(1_700_000_000)), 1_700_000_000);
        assert_eq!(unix_seconds(ticks(u64::from(u32::MAX) + 1)), 0);
        assert_eq!(unix_seconds(0), 0);
        assert_eq!(unix_seconds(u64::MAX), 0);
    }
}
