//! Finds the pieces of the Master File Table on disk and reads them.

use super::boot::Geometry;
use super::record::{
    ATTRIBUTE_LIST, Attribute, DATA, FileRecord, Reference, Run, u16_at, u32_at, u64_at,
};
use super::{Volume, unsupported};
use crate::walk::ScanError;

/// The largest alignment a volume may ask for.
pub(super) const ALIGN: usize = 4096;
/// Windows never writes a longer attribute list.
const MAX_ATTRIBUTE_LIST: u64 = 256 << 10;

/// Scratch memory satisfying the alignment promised by [`Volume::read_at`].
pub(super) struct AlignedBuffer {
    bytes: Vec<u8>,
    start: usize,
}

impl AlignedBuffer {
    pub fn new(len: usize) -> Self {
        let bytes = vec![0; len.next_multiple_of(ALIGN) + ALIGN];
        let start = bytes.as_ptr().addr().wrapping_neg() % ALIGN;
        Self { bytes, start }
    }

    /// `len` must not exceed the length asked for, rounded up to [`ALIGN`].
    pub fn slice_mut(&mut self, len: usize) -> &mut [u8] {
        &mut self.bytes[self.start..][..len]
    }
}

struct Extent {
    /// Position within the stream, in bytes.
    start: u64,
    len: u64,
    /// Position on the volume, in bytes.
    disk: u64,
}

/// Where the bytes of a stream without holes live on the volume.
pub(super) struct Extents {
    extents: Vec<Extent>,
    cluster_size: u64,
    len: u64,
}

impl Extents {
    fn new(cluster_size: u64) -> Self {
        Self {
            extents: Vec::new(),
            cluster_size,
            len: 0,
        }
    }

    /// Appends runs, or returns `None` if they contain a hole.
    fn extend(&mut self, runs: &[Run]) -> Option<()> {
        for run in runs {
            let disk = run.cluster?.checked_mul(self.cluster_size)?;
            let len = run.len.checked_mul(self.cluster_size)?;
            let end = self.len.checked_add(len)?;
            match self.extents.last_mut() {
                Some(last) if last.disk + last.len == disk => last.len += len,
                _ => self.extents.push(Extent {
                    start: self.len,
                    len,
                    disk,
                }),
            }
            self.len = end;
        }
        Some(())
    }

    /// Reads `len` bytes at `offset` of the stream into the front of `buffer`.
    ///
    /// `offset` must be a multiple of [`ALIGN`] or of the cluster size, whichever is smaller.
    pub fn read<'b>(
        &self,
        volume: &impl Volume,
        offset: u64,
        len: usize,
        buffer: &'b mut AlignedBuffer,
    ) -> Result<&'b mut [u8], ScanError> {
        let beyond = || unsupported("a stream is shorter than its size");
        // Sectors are never larger than this unit, and clusters are multiples of it.
        let unit = self.cluster_size.min(ALIGN as u64) as usize;
        let mut rest = buffer.slice_mut(len.next_multiple_of(unit));
        let mut position = offset;
        let mut index = self
            .extents
            .partition_point(|extent| extent.start + extent.len <= offset);
        // Extents start at arbitrary clusters, so later pieces can land on unaligned memory.
        let mut bounce = None;
        while !rest.is_empty() {
            let extent = self.extents.get(index).ok_or_else(beyond)?;
            let skip = position - extent.start;
            let piece = (extent.len - skip).min(rest.len() as u64) as usize;
            let (target, tail) = rest.split_at_mut(piece);
            if target.as_ptr().addr() % ALIGN == 0 {
                volume.read_at(extent.disk + skip, target)
            } else {
                let bounce = bounce.get_or_insert_with(|| AlignedBuffer::new(len));
                let aligned = bounce.slice_mut(piece);
                volume
                    .read_at(extent.disk + skip, aligned)
                    .map(|()| target.copy_from_slice(aligned))
            }
            .map_err(ScanError::Root)?;
            rest = tail;
            position += piece as u64;
            index += 1;
        }
        Ok(buffer.slice_mut(len))
    }
}

pub(super) struct Mft {
    pub extents: Extents,
    /// Bytes holding initialised records, a multiple of the record size.
    pub size: u64,
}

impl Mft {
    pub fn locate(volume: &impl Volume, geometry: &Geometry) -> Result<Self, ScanError> {
        // The mirror repeats the first records and survives damage to the originals.
        Self::from_record_zero(volume, geometry, geometry.mft_cluster).or_else(|error| {
            Self::from_record_zero(volume, geometry, geometry.mirror_cluster).or(Err(error))
        })
    }

    fn from_record_zero(
        volume: &impl Volume,
        geometry: &Geometry,
        cluster: u64,
    ) -> Result<Self, ScanError> {
        let damaged = || unsupported("the description of the Master File Table is damaged");
        let unit = geometry.cluster_size.min(ALIGN as u64) as usize;
        let len = geometry.record_size.next_multiple_of(unit);
        let mut buffer = AlignedBuffer::new(len);
        let bytes = buffer.slice_mut(len);
        let disk = cluster
            .checked_mul(geometry.cluster_size)
            .filter(|&disk| disk < geometry.volume_bytes())
            .ok_or_else(damaged)?;
        volume.read_at(disk, bytes).map_err(ScanError::Root)?;
        let record = FileRecord::open(&mut bytes[..geometry.record_size])
            .filter(|record| record.base.is_none())
            .ok_or_else(damaged)?;

        let data = record
            .attributes()
            .find(|attribute| is_mft_data(*attribute, 0))
            .ok_or_else(damaged)?;
        let mut extents = Extents::new(geometry.cluster_size);
        let runs = data.runs(geometry.clusters).ok_or_else(damaged)?;
        extents.extend(&runs).ok_or_else(damaged)?;
        let (Some(data_size), Some(valid)) = (data.data_size(), data.initialized_size()) else {
            return Err(damaged());
        };
        // Reading must stay proportional to the volume even if runs are repeated.
        if data_size > geometry.volume_bytes() {
            return Err(damaged());
        }
        if let Some(list) = record
            .attributes()
            .find(|attribute| attribute.kind == ATTRIBUTE_LIST)
            && extents.len < data_size
        {
            let pieces = read_attribute_list(volume, geometry, list)?;
            append_pieces(volume, geometry, &mut extents, pieces)?;
        }
        if extents.len < data_size {
            return Err(damaged());
        }
        let record_size = geometry.record_size as u64;
        let records = data_size.min(valid) / record_size;
        if u32::try_from(records).is_err() {
            return Err(unsupported("it has too many files"));
        }
        Ok(Self {
            extents,
            size: records * record_size,
        })
    }
}

fn is_mft_data(attribute: Attribute, vcn: u64) -> bool {
    attribute.kind == DATA
        && attribute.is_unnamed()
        && !attribute.is_resident()
        && attribute.lowest_vcn() == Some(vcn)
}

/// One further piece of the unnamed data stream.
struct Piece {
    vcn: u64,
    holder: Reference,
}

fn read_attribute_list(
    volume: &impl Volume,
    geometry: &Geometry,
    attribute: Attribute,
) -> Result<Vec<Piece>, ScanError> {
    let damaged = || unsupported("the attribute list of the Master File Table is damaged");
    let mut buffer;
    let mut rest = if attribute.is_resident() {
        attribute.value().ok_or_else(damaged)?
    } else {
        let size = attribute
            .data_size()
            .filter(|&size| size <= MAX_ATTRIBUTE_LIST)
            .ok_or_else(damaged)? as usize;
        let mut extents = Extents::new(geometry.cluster_size);
        let runs = attribute.runs(geometry.clusters).ok_or_else(damaged)?;
        extents.extend(&runs).ok_or_else(damaged)?;
        buffer = AlignedBuffer::new(size);
        extents.read(volume, 0, size, &mut buffer)?
    };
    let mut pieces = Vec::new();
    while let Some(kind) = u32_at(rest, 0) {
        let len = usize::from(u16_at(rest, 4).ok_or_else(damaged)?);
        if len < 0x18 || len > rest.len() {
            return Err(damaged());
        }
        let is_unnamed = rest[6] == 0;
        let vcn = u64_at(rest, 8).ok_or_else(damaged)?;
        if kind == DATA && is_unnamed && vcn != 0 {
            let holder = u64_at(rest, 0x10).and_then(Reference::new);
            let holder = holder.ok_or_else(damaged)?;
            pieces.push(Piece { vcn, holder });
        }
        rest = &rest[len..];
    }
    Ok(pieces)
}

/// Follows the extension records of the MFT, each of which lies in a piece already known.
fn append_pieces(
    volume: &impl Volume,
    geometry: &Geometry,
    extents: &mut Extents,
    mut pieces: Vec<Piece>,
) -> Result<(), ScanError> {
    let damaged = || unsupported("the Master File Table is missing a piece");
    let record_size = geometry.record_size;
    let block_size = record_size.max(ALIGN);
    let mut buffer = AlignedBuffer::new(block_size);
    pieces.sort_unstable_by_key(|piece| piece.vcn);
    for Piece { vcn, holder } in pieces {
        let offset = u64::from(holder.record) * record_size as u64;
        let within = (offset % block_size as u64) as usize;
        let block = offset - within as u64;
        let bytes = extents.read(volume, block, within + record_size, &mut buffer)?;
        let runs = FileRecord::open(&mut bytes[within..])
            .filter(|record| {
                holder.matches(record.sequence) && record.base.is_some_and(|base| base.record == 0)
            })
            .and_then(|record| record.attributes().find(|&piece| is_mft_data(piece, vcn)))
            .filter(|_| vcn == extents.len / geometry.cluster_size)
            .and_then(|piece| piece.runs(geometry.clusters))
            .ok_or_else(damaged)?;
        extents.extend(&runs).ok_or_else(damaged)?;
    }
    Ok(())
}
