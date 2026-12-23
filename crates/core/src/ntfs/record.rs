//! File records, their attributes and run lists. Every accessor tolerates arbitrary bytes.

/// Distance between the words protected by an update sequence, whatever the sector size.
const STRIDE: usize = 512;

const IN_USE: u16 = 1;
const DIRECTORY: u16 = 2;

pub(super) const STANDARD_INFORMATION: u32 = 0x10;
pub(super) const ATTRIBUTE_LIST: u32 = 0x20;
pub(super) const FILE_NAME: u32 = 0x30;
pub(super) const DATA: u32 = 0x80;
pub(super) const REPARSE_POINT: u32 = 0xC0;
const END: u32 = 0xFFFF_FFFF;

/// Attribute flags that add a "total allocated" field: compression method or sparse.
const COMPRESSED_OR_SPARSE: u16 = 0x80FF;

fn bytes_at<const N: usize>(bytes: &[u8], offset: usize) -> Option<[u8; N]> {
    bytes.get(offset..)?.first_chunk().copied()
}

pub(super) fn u16_at(bytes: &[u8], offset: usize) -> Option<u16> {
    bytes_at(bytes, offset).map(u16::from_le_bytes)
}

pub(super) fn u32_at(bytes: &[u8], offset: usize) -> Option<u32> {
    bytes_at(bytes, offset).map(u32::from_le_bytes)
}

pub(super) fn u64_at(bytes: &[u8], offset: usize) -> Option<u64> {
    bytes_at(bytes, offset).map(u64::from_le_bytes)
}

/// Points at a record and the generation of its contents.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Reference {
    pub record: u32,
    pub sequence: u16,
}

impl Reference {
    /// `None` when the record number exceeds what NTFS can address.
    pub fn new(raw: u64) -> Option<Self> {
        Some(Self {
            record: u32::try_from(raw & 0xFFFF_FFFF_FFFF).ok()?,
            sequence: (raw >> 48) as u16,
        })
    }

    /// A zero sequence number means the reference is unchecked.
    pub fn matches(self, sequence: u16) -> bool {
        self.sequence == 0 || self.sequence == sequence
    }
}

/// A file record that is in use and has passed its integrity check.
#[derive(Clone, Copy, Debug)]
pub(super) struct FileRecord<'a> {
    bytes: &'a [u8],
    first_attribute: usize,
    pub sequence: u16,
    pub is_dir: bool,
    /// The record this one extends; `None` for a base record.
    pub base: Option<Reference>,
}

impl<'a> FileRecord<'a> {
    /// Verifies and undoes the update sequence in place, then reads the header.
    pub fn open(bytes: &'a mut [u8]) -> Option<Self> {
        let flags = u16_at(bytes, 0x16)?;
        if !bytes.starts_with(b"FILE") || flags & IN_USE == 0 {
            return None;
        }
        apply_fixups(bytes)?;
        let bytes = &*bytes;
        let used = u32_at(bytes, 0x18)? as usize;
        let base = match u64_at(bytes, 0x20)? {
            0 => None,
            raw => Some(Reference::new(raw)?),
        };
        Some(Self {
            bytes: &bytes[..used.min(bytes.len())],
            first_attribute: usize::from(u16_at(bytes, 0x14)?),
            sequence: u16_at(bytes, 0x10)?,
            is_dir: flags & DIRECTORY != 0,
            base,
        })
    }

    pub fn attributes(self) -> impl Iterator<Item = Attribute<'a>> {
        let mut rest = self.bytes.get(self.first_attribute..).unwrap_or_default();
        std::iter::from_fn(move || {
            let kind = u32_at(rest, 0).filter(|&kind| kind != END)?;
            let len = u32_at(rest, 4)? as usize;
            if len < 0x18 {
                return None;
            }
            let (bytes, tail) = rest.split_at_checked(len)?;
            rest = tail;
            Some(Attribute { kind, bytes })
        })
    }
}

fn apply_fixups(record: &mut [u8]) -> Option<()> {
    let array = usize::from(u16_at(record, 4)?);
    let strides = record.len() / STRIDE;
    if usize::from(u16_at(record, 6)?) != strides + 1 || array + 2 * (strides + 1) > STRIDE - 2 {
        return None;
    }
    let expected = u16_at(record, array)?;
    for stride in 0..strides {
        let end = (stride + 1) * STRIDE - 2;
        if u16_at(record, end)? != expected {
            return None;
        }
        let saved = array + 2 * (stride + 1);
        record.copy_within(saved..saved + 2, end);
    }
    Some(())
}

#[derive(Clone, Copy, Debug)]
pub(super) struct Attribute<'a> {
    pub kind: u32,
    bytes: &'a [u8],
}

impl<'a> Attribute<'a> {
    pub fn is_unnamed(self) -> bool {
        self.bytes[9] == 0
    }

    pub fn is_resident(self) -> bool {
        self.bytes[8] == 0
    }

    /// Content of a resident attribute.
    pub fn value(self) -> Option<&'a [u8]> {
        if !self.is_resident() {
            return None;
        }
        let len = u32_at(self.bytes, 0x10)? as usize;
        let start = usize::from(u16_at(self.bytes, 0x14)?);
        self.bytes.get(start..)?.get(..len)
    }

    /// First cluster, within the stream, described by this piece of a non-resident attribute.
    pub fn lowest_vcn(self) -> Option<u64> {
        u64_at(self.bytes, 0x10)
    }

    /// Bytes of disk held by the whole stream; only meaningful in its first piece.
    pub fn allocated(self) -> Option<u64> {
        let flags = u16_at(self.bytes, 0x0C)?;
        let has_total = self.runs_offset()? >= 0x48 && flags & COMPRESSED_OR_SPARSE != 0;
        u64_at(self.bytes, if has_total { 0x40 } else { 0x28 })
    }

    pub fn data_size(self) -> Option<u64> {
        u64_at(self.bytes, 0x30).filter(|&size| i64::try_from(size).is_ok())
    }

    pub fn initialized_size(self) -> Option<u64> {
        u64_at(self.bytes, 0x38)
    }

    fn runs_offset(self) -> Option<usize> {
        u16_at(self.bytes, 0x20).map(usize::from)
    }

    /// Decodes the run list, or `None` if it is malformed or leaves a volume of `clusters`.
    pub fn runs(self, clusters: u64) -> Option<Vec<Run>> {
        if self.is_resident() {
            return None;
        }
        decode_runs(self.bytes.get(self.runs_offset()?..)?, clusters)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Run {
    /// First cluster on disk; `None` for a hole.
    pub cluster: Option<u64>,
    pub len: u64,
}

fn decode_runs(mut bytes: &[u8], clusters: u64) -> Option<Vec<Run>> {
    let mut runs = Vec::new();
    let mut position = 0i64;
    loop {
        let (&header, rest) = bytes.split_first()?;
        if header == 0 {
            return Some(runs);
        }
        let (len, rest) = rest.split_at_checked(usize::from(header & 0x0F))?;
        let (delta, rest) = rest.split_at_checked(usize::from(header >> 4))?;
        bytes = rest;
        let len = u64::try_from(signed(len)?).ok().filter(|&len| len > 0)?;
        let cluster = if delta.is_empty() {
            None
        } else {
            position = position.checked_add(signed(delta)?)?;
            let start = u64::try_from(position).ok()?;
            if start.checked_add(len)? > clusters {
                return None;
            }
            Some(start)
        };
        runs.push(Run { cluster, len });
    }
}

/// Little-endian two's complement integer of up to eight bytes.
fn signed(bytes: &[u8]) -> Option<i64> {
    let negative = bytes.last()? & 0x80 != 0;
    let mut wide = [if negative { 0xFF } else { 0 }; 8];
    wide.get_mut(..bytes.len())?.copy_from_slice(bytes);
    Some(i64::from_le_bytes(wide))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(cluster: impl Into<Option<u64>>, len: u64) -> Run {
        Run {
            cluster: cluster.into(),
            len,
        }
    }

    #[test]
    fn decodes_runs_with_holes_and_backward_jumps() {
        let bytes = [
            0x21, 0x18, 0x34, 0x56, 0x01, 0x05, 0x11, 0x04, 0xF0, 0x12, 0x00, 0x01, 0x20, 0x00,
        ];
        assert_eq!(
            decode_runs(&bytes, 1 << 20),
            Some(vec![
                run(0x5634, 0x18),
                run(None, 5),
                run(0x5624, 4),
                run(0x5644, 0x100),
            ])
        );
        assert_eq!(decode_runs(&[0], 1), Some(vec![]));
    }

    #[test]
    fn rejects_malformed_runs() {
        for bytes in [
            &[][..],
            &[0x11],
            &[0x11, 1],
            &[0x11, 1, 1],
            &[0x11, 0, 1, 0],
            &[0x11, 0x80, 1, 0],
            &[0x10, 1, 0],
            &[0x11, 1, 0xFF, 0],
            &[0x11, 1, 100, 0],
            &[0x19, 1, 1, 1, 1, 1, 1, 1, 1, 0, 1, 0],
            &[0x18, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0x7F, 1, 0],
        ] {
            assert_eq!(decode_runs(bytes, 100), None, "{bytes:x?}");
        }
    }

    #[test]
    fn fixups_restore_words_and_catch_torn_writes() {
        let mut record = vec![0u8; 1024];
        record[..4].copy_from_slice(b"FILE");
        record[4..8].copy_from_slice(&[0x30, 0, 3, 0]);
        record[0x16] = 1;
        record[0x30..0x36].copy_from_slice(&[7, 0, 1, 2, 3, 4]);
        record[510] = 7;
        record[1022] = 7;
        let mut torn = record.clone();
        assert!(FileRecord::open(&mut record).is_some());
        assert_eq!(
            (&record[510..512], &record[1022..]),
            (&[1, 2][..], &[3, 4][..])
        );
        torn[1022] = 6;
        assert!(FileRecord::open(&mut torn).is_none());
    }
}
