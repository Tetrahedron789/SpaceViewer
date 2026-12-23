//! Makes the payload that `unpack.rs` reads: the number of files; the length of the path, the
//! path and the size of each; and then the contents of all of them in a row, compressed. Numbers
//! are little-endian.

use std::io::{self, Error};
use std::path::{Path, PathBuf};
use windows::Win32::Storage::Compression::*;

/// The payload, and a number that changes with its contents.
pub fn pack(folder: &Path) -> io::Result<(Vec<u8>, u64)> {
    let mut paths = Vec::new();
    list(folder, &mut paths)?;
    paths.sort();
    let mut payload = (paths.len() as u32).to_le_bytes().to_vec();
    let mut contents = Vec::new();
    for path in paths {
        let name = path
            .strip_prefix(folder)
            .ok()
            .and_then(Path::to_str)
            .ok_or_else(|| Error::other("a file name is not Unicode"))?;
        let mut data = std::fs::read(&path)?;
        payload.extend((name.len() as u32).to_le_bytes());
        payload.extend(name.as_bytes());
        payload.extend((data.len() as u64).to_le_bytes());
        contents.append(&mut data);
    }
    // FNV-1a
    let id = payload
        .iter()
        .chain(&contents)
        .fold(0xcbf2_9ce4_8422_2325_u64, |hash, &byte| {
            (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
        });
    payload.append(&mut compress(&contents)?);
    Ok((payload, id))
}

fn list(folder: &Path, paths: &mut Vec<PathBuf>) -> io::Result<()> {
    for entry in std::fs::read_dir(folder)? {
        let entry = entry?;
        if entry.file_type()?.is_dir() {
            list(&entry.path(), paths)?;
        } else {
            paths.push(entry.path());
        }
    }
    Ok(())
}

fn compress(data: &[u8]) -> io::Result<Vec<u8>> {
    /// The larger, the better it compresses, at the cost of memory for unpacking.
    static BLOCK: u32 = 64 << 20;
    let mut handle = COMPRESSOR_HANDLE::default();
    let mut compressed = vec![0_u8; data.len() + (1 << 20)];
    let mut size = 0;
    // SAFETY: All buffers have the sizes given and outlive the calls. The handle is closed once.
    unsafe {
        CreateCompressor(COMPRESS_ALGORITHM_LZMS, None, &mut handle)?;
        let result = SetCompressorInformation(
            handle,
            COMPRESS_INFORMATION_CLASS_BLOCK_SIZE,
            (&raw const BLOCK).cast(),
            size_of_val(&BLOCK),
        )
        .and_then(|()| {
            Compress(
                handle,
                Some(data.as_ptr().cast()),
                data.len(),
                Some(compressed.as_mut_ptr().cast()),
                compressed.len(),
                &mut size,
            )
        });
        CloseCompressor(handle)?;
        result?;
    }
    compressed.truncate(size);
    Ok(compressed)
}
