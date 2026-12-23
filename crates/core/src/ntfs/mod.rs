//! Builds a [`Tree`] straight from the Master File Table of an NTFS volume.

mod assemble;
mod boot;
mod collect;
mod mft;
mod record;

use crate::tree::{NodeId, SizeMetric, Tree};
use crate::walk::{Progress, ScanError};
use boot::Geometry;
use collect::Chunk;
use mft::{AlignedBuffer, Mft};
use std::io;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::thread;

/// Bytes of MFT handled as one unit of work: a multiple of every cluster and record size.
const CHUNK: usize = 4 << 20;
const MAX_WORKERS: usize = 8;
/// Share of the progress bar given to reading; the rest is for assembling the tree.
const READ_PERMILLE: usize = 950;

/// Random access to a raw volume. Offsets and lengths are always multiples of the sector size,
/// and buffers are aligned to at least 4096 bytes.
pub trait Volume: Sync {
    fn read_at(&self, offset: u64, buffer: &mut [u8]) -> io::Result<()>;
}

/// Reads the whole MFT and assembles the tree of the volume mounted at `root_path`, e.g. `C:\`.
///
/// Any structural surprise yields [`ScanError::Unsupported`] so the caller can fall back to
/// walking folders; malformed input must never panic or loop.
pub fn scan(volume: &impl Volume, root_path: &str, progress: &Progress) -> Result<Tree, ScanError> {
    progress.set_current(root_path);
    let result = scan_volume(volume, root_path, progress);
    let (files, folders, bytes, permille) = match &result {
        Ok(tree) => (
            u64::from(tree.file_count(NodeId::ROOT)),
            u64::from(tree.dir_count(NodeId::ROOT)),
            tree.size(NodeId::ROOT, SizeMetric::Allocated),
            1000,
        ),
        Err(ScanError::Cancelled) => return result,
        // The caller may start over with another scanner and the same counters.
        Err(_) => (0, 0, 0, 0),
    };
    progress.files.store(files, Ordering::Relaxed);
    progress.folders.store(folders, Ordering::Relaxed);
    progress.bytes.store(bytes, Ordering::Relaxed);
    progress.permille.store(permille, Ordering::Relaxed);
    result
}

fn scan_volume(
    volume: &impl Volume,
    root_path: &str,
    progress: &Progress,
) -> Result<Tree, ScanError> {
    let geometry = Geometry::read(volume)?;
    let mft = Mft::locate(volume, &geometry)?;
    let chunks = read_chunks(volume, &geometry, &mft, progress)?;
    assemble::assemble(chunks, root_path, progress)
}

/// Parses the MFT on several threads and returns the chunks in record order.
fn read_chunks(
    volume: &impl Volume,
    geometry: &Geometry,
    mft: &Mft,
    progress: &Progress,
) -> Result<Vec<Chunk>, ScanError> {
    let total = mft.size.div_ceil(CHUNK as u64) as usize;
    let next = AtomicUsize::new(0);
    let done = AtomicUsize::new(0);
    let failed = AtomicBool::new(false);

    let work = || -> Result<Vec<(usize, Chunk)>, ScanError> {
        let mut buffer = AlignedBuffer::new(mft.size.min(CHUNK as u64) as usize);
        let mut parsed = Vec::new();
        while !failed.load(Ordering::Relaxed) {
            if progress.is_cancelled() {
                return Err(ScanError::Cancelled);
            }
            let index = next.fetch_add(1, Ordering::Relaxed);
            if index >= total {
                break;
            }
            let start = index as u64 * CHUNK as u64;
            let len = (mft.size - start).min(CHUNK as u64) as usize;
            let bytes = mft
                .extents
                .read(volume, start, len, &mut buffer)
                .inspect_err(|_| failed.store(true, Ordering::Relaxed))?;
            let first = (start / geometry.record_size as u64) as u32;
            let chunk = collect::parse_chunk(volume, geometry, bytes, first);

            let (files, folders, bytes) = chunk.totals();
            progress.files.fetch_add(files, Ordering::Relaxed);
            progress.folders.fetch_add(folders, Ordering::Relaxed);
            progress.bytes.fetch_add(bytes, Ordering::Relaxed);
            let finished = done.fetch_add(1, Ordering::Relaxed) + 1;
            progress
                .permille
                .fetch_max((finished * READ_PERMILLE / total) as u64, Ordering::Relaxed);
            parsed.push((index, chunk));
        }
        Ok(parsed)
    };

    let workers = thread::available_parallelism()
        .map_or(1, usize::from)
        .min(MAX_WORKERS)
        .min(total);
    let mut chunks = thread::scope(|scope| {
        // A thread that cannot be started only costs speed: this one works through the rest.
        let helpers: Vec<_> = (1..workers)
            .map_while(|_| thread::Builder::new().spawn_scoped(scope, work).ok())
            .collect();
        let mut result = work();
        for helper in helpers {
            let parsed = helper
                .join()
                .unwrap_or_else(|_| Err(unsupported("an MFT worker stopped unexpectedly")));
            result = result.and_then(|mut all| {
                all.extend(parsed?);
                Ok(all)
            });
        }
        result
    })?;
    if chunks.len() != total {
        return Err(unsupported("the Master File Table was not read completely"));
    }
    chunks.sort_unstable_by_key(|&(index, _)| index);
    Ok(chunks.into_iter().map(|(_, chunk)| chunk).collect())
}

fn unsupported(reason: &str) -> ScanError {
    ScanError::Unsupported(format!("Cannot read this NTFS volume directly: {reason}."))
}
