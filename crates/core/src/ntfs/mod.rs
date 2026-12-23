//! Builds a [`Tree`] straight from the Master File Table of an NTFS volume.

use crate::tree::Tree;
use crate::walk::{Progress, ScanError};
use std::io;

/// Random access to a raw volume. Offsets and lengths are always multiples of the sector size,
/// and buffers are aligned to at least 4096 bytes.
pub trait Volume: Sync {
    fn read_at(&self, offset: u64, buffer: &mut [u8]) -> io::Result<()>;
}

/// Reads the whole MFT and assembles the tree of the volume mounted at `root_path`, e.g. `C:\`.
///
/// Any structural surprise yields [`ScanError::Unsupported`] so the caller can fall back to
/// walking folders; malformed input must never panic or loop.
pub fn scan(
    _volume: &impl Volume,
    _root_path: &str,
    _progress: &Progress,
) -> Result<Tree, ScanError> {
    todo!()
}
