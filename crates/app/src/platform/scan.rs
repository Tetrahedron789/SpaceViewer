//! Scans a folder or drive, by the fastest method that is available.

use super::drives::{self, DriveKind};
use super::{describe_io, from_wide, process, suppress_error_dialogs, verbatim};
use spaceviewer_core::ntfs;
use spaceviewer_core::tree::{Batch, Tree, flags};
use spaceviewer_core::walk::{Lister, Progress, ScanError, walk};
use std::fs::{File, OpenOptions};
use std::io;
use std::mem::offset_of;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::fs::{FileExt, MetadataExt, OpenOptionsExt};
use std::os::windows::io::AsRawHandle;
use std::sync::Once;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{
    ERROR_CALL_NOT_IMPLEMENTED, ERROR_FILE_NOT_FOUND, ERROR_INVALID_FUNCTION, ERROR_INVALID_LEVEL,
    ERROR_INVALID_PARAMETER, ERROR_NO_MORE_FILES, ERROR_NOT_SUPPORTED, ERROR_PATH_NOT_FOUND,
    HANDLE, WIN32_ERROR,
};
use windows::Win32::Storage::FileSystem::{
    FILE_ATTRIBUTE_COMPRESSED, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_HIDDEN,
    FILE_ATTRIBUTE_OFFLINE, FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS, FILE_ATTRIBUTE_RECALL_ON_OPEN,
    FILE_ATTRIBUTE_REPARSE_POINT, FILE_ATTRIBUTE_SPARSE_FILE, FILE_ATTRIBUTE_SYSTEM,
    FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_NO_BUFFERING, FILE_FLAG_OPEN_REPARSE_POINT,
    FILE_FLAGS_AND_ATTRIBUTES, FILE_FULL_DIR_INFO, FILE_ID_BOTH_DIR_INFO,
    FILE_INFO_BY_HANDLE_CLASS, FILE_LIST_DIRECTORY, FileFullDirectoryInfo,
    FileFullDirectoryRestartInfo, FileIdBothDirectoryInfo, FileIdBothDirectoryRestartInfo,
    GetCompressedFileSizeW, GetDiskFreeSpaceW, GetFileInformationByHandleEx,
    GetVolumeInformationByHandleW,
};
use windows::Win32::System::IO::DeviceIoControl;
use windows::Win32::System::Ioctl::{
    DEVICE_SEEK_PENALTY_DESCRIPTOR, IOCTL_STORAGE_QUERY_PROPERTY, PropertyStandardQuery,
    STORAGE_PROPERTY_QUERY, StorageDeviceSeekPenaltyProperty,
};
use windows::core::{HSTRING, PCWSTR};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Method {
    MasterFileTable,
    Folders,
}

#[derive(Debug)]
pub struct Outcome {
    pub tree: Tree,
    pub method: Method,
    pub elapsed: Duration,
    /// Folders that could not be read.
    pub denied: u64,
    /// Total and free bytes at the end of the scan, if a whole drive was scanned.
    pub volume: Option<(u64, u64)>,
    /// Whether the files are on another computer.
    pub remote: bool,
}

/// Scans everything below `path`, which should come from [`drives::normalize`].
///
/// `fast` permits reading the Master File Table where that is possible.
pub fn scan(path: &str, fast: bool, progress: &Progress) -> Result<Outcome, ScanError> {
    let start = Instant::now();
    suppress_error_dialogs();
    let elevated = process::is_elevated();
    if elevated {
        static ENABLE: Once = Once::new();
        ENABLE.call_once(|| {
            let _ = process::enable_backup_privilege();
        });
    }
    let whole_drive = drives::is_volume_root(path);
    let source = Source::inspect(path).map_err(root_error)?;

    let mut scanned = None;
    if fast && whole_drive && elevated && source.ntfs && !source.remote {
        match read_file_table(path, progress) {
            Ok(tree) => scanned = Some((tree, Method::MasterFileTable)),
            Err(ScanError::Cancelled) => return Err(ScanError::Cancelled),
            Err(_) => {
                for counter in [
                    &progress.files,
                    &progress.folders,
                    &progress.bytes,
                    &progress.denied,
                    &progress.permille,
                ] {
                    counter.store(0, Ordering::Relaxed);
                }
            }
        }
    }
    let (tree, method) = match scanned {
        Some(scanned) => scanned,
        None => (walk_folders(path, &source, progress)?, Method::Folders),
    };
    Ok(Outcome {
        tree,
        method,
        elapsed: start.elapsed(),
        denied: progress.denied.load(Ordering::Relaxed),
        volume: whole_drive.then(|| drives::usage(path)).flatten(),
        remote: source.remote,
    })
}

fn walk_folders(path: &str, source: &Source, progress: &Progress) -> Result<Tree, ScanError> {
    let threads = if source.remote || has_seek_penalty(path) {
        4
    } else {
        // They mostly wait for the drive, which works best with many requests at once.
        std::thread::available_parallelism().map_or(8, |count| (count.get() * 2).clamp(8, 32))
    };
    let threads = std::env::var("BENCH_THREADS").map_or(threads, |text| text.parse().unwrap());
    walk(path, threads, progress, || {
        FolderLister::new(path, source, progress)
    })
    .map_err(|error| match error {
        ScanError::Root(error) => root_error(error),
        other => other,
    })
}

/// Replaces the text of an error by one that is fit for users.
fn root_error(error: io::Error) -> ScanError {
    ScanError::Root(io::Error::new(error.kind(), describe_io(&error)))
}

fn read_file_table(root: &str, progress: &Progress) -> Result<Tree, ScanError> {
    let device = format!(r"\\.\{}", root.trim_end_matches('\\'));
    let volume = OpenOptions::new()
        .read(true)
        .custom_flags(FILE_FLAG_NO_BUFFERING.0)
        .open(device)
        .map_err(ScanError::Root)?;
    ntfs::scan(&RawVolume(volume), root, progress)
}

struct RawVolume(File);

impl ntfs::Volume for RawVolume {
    fn read_at(&self, mut offset: u64, buffer: &mut [u8]) -> io::Result<()> {
        // Stays far below the 32-bit limit of one request, and aligned to any sector size.
        for chunk in buffer.chunks_mut(64 << 20) {
            // Only a request that reaches beyond the end of the volume comes back short.
            if self.0.seek_read(chunk, offset)? != chunk.len() {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
            offset = offset.saturating_add(chunk.len() as u64);
        }
        Ok(())
    }
}

/// Properties of the file system that is being scanned.
struct Source {
    ntfs: bool,
    remote: bool,
    cluster: u64,
}

impl Source {
    fn inspect(path: &str) -> io::Result<Self> {
        let folder = open_folder(&verbatim(path), true)?;
        let mut name = [0; 261];
        // SAFETY: The handle is open, and the buffer is passed with its length.
        let _ = unsafe {
            GetVolumeInformationByHandleW(
                HANDLE(folder.as_raw_handle()),
                None,
                None,
                None,
                None,
                Some(&mut name),
            )
        };
        Ok(Self {
            ntfs: from_wide(&name).eq_ignore_ascii_case("NTFS"),
            remote: drive_of(path).is_none_or(|drive| {
                DriveKind::of(&format!("{drive}\\")) == Some(DriveKind::Network)
            }),
            cluster: cluster_size(path).unwrap_or(4096),
        })
    }
}

/// The `C:` of a path that has one.
fn drive_of(path: &str) -> Option<&str> {
    path.get(..2).filter(|drive| drive.ends_with(':'))
}

fn cluster_size(path: &str) -> Option<u64> {
    let mut path = verbatim(path);
    if !path.ends_with('\\') {
        path.push('\\');
    }
    let (mut sectors, mut bytes) = (0, 0);
    // SAFETY: Both results outlive the call.
    unsafe {
        GetDiskFreeSpaceW(
            &HSTRING::from(path),
            Some(&mut sectors),
            Some(&mut bytes),
            None,
            None,
        )
    }
    .ok()?;
    Some(u64::from(sectors) * u64::from(bytes)).filter(|&size| size != 0)
}

/// Whether the drive is known to be a rotating disk, which parallel requests slow down.
fn has_seek_penalty(path: &str) -> bool {
    let Some(drive) = drive_of(path) else {
        return false;
    };
    // Asking for no access at all works without administrator rights.
    let Ok(device) = OpenOptions::new()
        .access_mode(0)
        .open(format!(r"\\.\{drive}"))
    else {
        return false;
    };
    let query = STORAGE_PROPERTY_QUERY {
        PropertyId: StorageDeviceSeekPenaltyProperty,
        QueryType: PropertyStandardQuery,
        ..Default::default()
    };
    let mut answer = DEVICE_SEEK_PENALTY_DESCRIPTOR::default();
    // SAFETY: Both buffers are of the type this request expects and passed with their size.
    let result = unsafe {
        DeviceIoControl(
            HANDLE(device.as_raw_handle()),
            IOCTL_STORAGE_QUERY_PROPERTY,
            Some((&raw const query).cast()),
            size_of_val(&query) as u32,
            Some((&raw mut answer).cast()),
            size_of_val(&answer) as u32,
            Some(&mut 0),
            None,
        )
    };
    result.is_ok() && answer.IncursSeekPenalty != 0
}

/// Opens a folder for listing; `follow` decides what happens to a link.
fn open_folder(verbatim: &str, follow: bool) -> io::Result<File> {
    let flags = if follow {
        FILE_FLAG_BACKUP_SEMANTICS
    } else {
        FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT
    };
    // Sharing for reading, writing and deleting is the default.
    OpenOptions::new()
        .access_mode(FILE_LIST_DIRECTORY.0)
        .custom_flags(flags.0)
        .open(verbatim)
}

/// The ways to list a folder, best first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Api {
    /// With file identifiers.
    Ids,
    /// Without identifiers. All that some network servers support.
    Full,
    /// `FindFirstFile`, which works everywhere but does not tell allocated sizes.
    Find,
}

struct FolderLister<'a> {
    root: &'a str,
    source: &'a Source,
    progress: &'a Progress,
    api: Api,
    buffer: Vec<u8>,
    /// Name of the current entry.
    name: String,
    /// Verbatim path of the current folder, ending in a backslash.
    folder: Vec<u16>,
}

const BUFFER: usize = 256 << 10;
const ALIGNMENT: usize = 8;

/// Larger NTFS files cannot be stored within their file record.
const MAX_RESIDENT: u64 = 4096;

struct Item {
    attributes: u32,
    link: bool,
    logical: u64,
    /// `None` if the file system did not say.
    allocated: Option<u64>,
    /// Windows file time of the last change.
    written: u64,
    id: u64,
}

impl Item {
    fn has(&self, attributes: FILE_FLAGS_AND_ATTRIBUTES) -> bool {
        self.attributes & attributes.0 != 0
    }
}

impl<'a> FolderLister<'a> {
    fn new(root: &'a str, source: &'a Source, progress: &'a Progress) -> Self {
        suppress_error_dialogs();
        Self {
            root,
            source,
            progress,
            api: Api::Ids,
            buffer: vec![0; BUFFER + ALIGNMENT],
            name: String::new(),
            folder: Vec::new(),
        }
    }

    /// Lists an open folder. `Ok(false)` if the file system does not support this `layout`.
    fn query(
        &mut self,
        folder: &File,
        layout: &Layout,
        batch: &mut Batch,
        ids: &mut Vec<u64>,
    ) -> io::Result<bool> {
        // Moved out so that `self` stays available while reading from it.
        let mut memory = std::mem::take(&mut self.buffer);
        let start = memory.as_ptr().align_offset(ALIGNMENT).min(ALIGNMENT);
        let buffer = &mut memory[start..start + BUFFER];
        let mut first = true;
        let result = loop {
            if self.progress.is_cancelled() {
                break Err(io::ErrorKind::Interrupted.into());
            }
            // Should a driver report success without data, this reads as the end.
            buffer[..layout.name].fill(0);
            let class = if first { layout.restart } else { layout.next };
            match fill(folder, class, buffer) {
                Ok(()) => {}
                Err(error) if is(&error, &[ERROR_NO_MORE_FILES]) => break Ok(true),
                // An empty root folder of a FAT volume.
                Err(error) if first && is(&error, &[ERROR_FILE_NOT_FOUND]) => break Ok(true),
                Err(error) if first && is(&error, UNSUPPORTED) => break Ok(false),
                Err(error) => break Err(error),
            }
            first = false;
            match self.read_records(buffer, layout, batch, ids) {
                Ok(true) => {}
                Ok(false) => break Ok(true),
                Err(error) => break Err(error),
            }
        };
        self.buffer = memory;
        result
    }

    /// Adds the entries of one buffer. `Ok(false)` means that no more will follow.
    fn read_records(
        &mut self,
        buffer: &[u8],
        layout: &Layout,
        batch: &mut Batch,
        ids: &mut Vec<u64>,
    ) -> io::Result<bool> {
        let malformed = || io::Error::from(io::ErrorKind::InvalidData);
        let mut rest = buffer;
        loop {
            if rest.len() < layout.name {
                return Err(malformed());
            }
            let length = read_u32(rest, NAME_LENGTH) as usize;
            if length == 0 {
                return Ok(false);
            }
            let name = rest[layout.name..].get(..length).ok_or_else(malformed)?;
            let (units, _) = name.as_chunks();
            let units = units.iter().map(|&unit| u16::from_le_bytes(unit));
            let attributes = read_u32(rest, ATTRIBUTES);
            let item = Item {
                attributes,
                link: is_link(attributes, read_u32(rest, REPARSE_TAG)),
                logical: read_u64(rest, LOGICAL),
                allocated: Some(read_u64(rest, ALLOCATED)),
                written: read_u64(rest, WRITTEN),
                id: match layout.id {
                    Some(id) if self.source.ntfs => read_u64(rest, id),
                    _ => 0,
                },
            };
            self.add(units, &item, batch, ids);
            match read_u32(rest, NEXT) as usize {
                0 => return Ok(true),
                next => rest = rest.get(next..).ok_or_else(malformed)?,
            }
        }
    }

    fn find(&mut self, folder: &str, batch: &mut Batch, ids: &mut Vec<u64>) -> io::Result<()> {
        for entry in std::fs::read_dir(folder)? {
            if self.progress.is_cancelled() {
                return Err(io::ErrorKind::Interrupted.into());
            }
            let entry = entry?;
            // Comes with the listing; does not access the file.
            let data = entry.metadata()?;
            let item = Item {
                attributes: data.file_attributes(),
                link: data.file_type().is_symlink(),
                logical: data.file_size(),
                allocated: None,
                written: data.last_write_time(),
                id: 0,
            };
            self.add(entry.file_name().encode_wide(), &item, batch, ids);
        }
        Ok(())
    }

    fn add(
        &mut self,
        name: impl Iterator<Item = u16> + Clone,
        item: &Item,
        batch: &mut Batch,
        ids: &mut Vec<u64>,
    ) {
        const CLOUD: FILE_FLAGS_AND_ATTRIBUTES = FILE_FLAGS_AND_ATTRIBUTES(
            FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS.0
                | FILE_ATTRIBUTE_RECALL_ON_OPEN.0
                | FILE_ATTRIBUTE_OFFLINE.0,
        );
        let mut flags = 0;
        self.name.clear();
        for character in char::decode_utf16(name.clone()) {
            self.name.push(character.unwrap_or_else(|_| {
                flags |= flags::LOSSY_NAME;
                char::REPLACEMENT_CHARACTER
            }));
        }
        if matches!(&*self.name, "." | "..") {
            return;
        }
        for (attributes, flag) in [
            (FILE_ATTRIBUTE_DIRECTORY, flags::DIR),
            (FILE_ATTRIBUTE_HIDDEN, flags::HIDDEN),
            (FILE_ATTRIBUTE_SYSTEM, flags::SYSTEM),
            (FILE_ATTRIBUTE_COMPRESSED, flags::COMPRESSED),
            (CLOUD, flags::CLOUD),
        ] {
            if item.has(attributes) {
                flags |= flag;
            }
        }
        let (mut allocated, mut logical, mut id) = (0, 0, item.id);
        if item.link {
            flags |= flags::REPARSE;
            id = 0;
        } else if flags & flags::DIR == 0 {
            logical = item.logical;
            allocated = self.allocated(name, item, flags & flags::CLOUD != 0);
        }
        batch.push(
            &self.name,
            flags,
            allocated,
            logical,
            unix_time(item.written),
        );
        ids.push(id);
    }

    fn allocated(&mut self, name: impl Iterator<Item = u16>, item: &Item, cloud: bool) -> u64 {
        let reported = item.allocated.unwrap_or(0);
        let missing = reported == 0 && item.logical > 0 && !cloud;
        // Listings give the original size of files that Windows itself compressed, and nothing to
        // tell them by. Compression cannot save anything on smaller ones.
        let suspicious = self.source.ntfs
            && !self.source.remote
            && !cloud
            && item.logical > MAX_RESIDENT.max(self.source.cluster);
        if (suspicious || item.has(FILE_ATTRIBUTE_COMPRESSED | FILE_ATTRIBUTE_SPARSE_FILE))
            && !item.has(FILE_ATTRIBUTE_RECALL_ON_OPEN)
            && let Some(actual) = self.compressed_size(name)
        {
            return actual
                .checked_next_multiple_of(self.source.cluster)
                .unwrap_or(actual);
        }
        if missing && (!self.source.ntfs || item.allocated.is_none()) {
            return item
                .logical
                .checked_next_multiple_of(self.source.cluster)
                .unwrap_or(item.logical);
        }
        reported
    }

    /// Bytes on disk of a compressed or sparse file in the current folder.
    fn compressed_size(&mut self, name: impl Iterator<Item = u16>) -> Option<u64> {
        let length = self.folder.len();
        self.folder.extend(name);
        self.folder.push(0);
        let mut high = 0;
        // SAFETY: The path ends in the NUL that was just added.
        let low = unsafe { GetCompressedFileSizeW(PCWSTR(self.folder.as_ptr()), Some(&mut high)) };
        let failed = low == u32::MAX && io::Error::last_os_error().raw_os_error() != Some(0);
        self.folder.truncate(length);
        (!failed).then_some(u64::from(high) << 32 | u64::from(low))
    }

    /// Skips calls that did not work, but never gives up on NTFS because of a single folder.
    fn remember(&mut self, api: Api) {
        if !self.source.ntfs {
            self.api = api;
        }
    }
}

impl Lister for FolderLister<'_> {
    fn list(&mut self, path: &str, batch: &mut Batch, ids: &mut Vec<u64>) -> io::Result<()> {
        let is_root = path == self.root;
        let full = verbatim(path);
        let folder = match open_folder(&full, is_root) {
            // Deleted since its parent was listed.
            Err(error) if !is_root && is(&error, &[ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND]) => {
                return Ok(());
            }
            result => result?,
        };
        self.folder.clear();
        self.folder.extend(full.encode_utf16());
        if !full.ends_with('\\') {
            self.folder.push(u16::from(b'\\'));
        }
        for (api, layout) in [(Api::Ids, Layout::IDS), (Api::Full, Layout::FULL)] {
            if api >= self.api && self.query(&folder, &layout, batch, ids)? {
                self.remember(api);
                return Ok(());
            }
        }
        drop(folder);
        self.find(&full, batch, ids)?;
        self.remember(Api::Find);
        Ok(())
    }
}

/// What file systems answer to an information class they do not know.
const UNSUPPORTED: &[WIN32_ERROR] = &[
    ERROR_INVALID_PARAMETER,
    ERROR_NOT_SUPPORTED,
    ERROR_INVALID_FUNCTION,
    ERROR_INVALID_LEVEL,
    ERROR_CALL_NOT_IMPLEMENTED,
];

fn is(error: &io::Error, codes: &[WIN32_ERROR]) -> bool {
    error
        .raw_os_error()
        .is_some_and(|raw| codes.contains(&WIN32_ERROR(raw as u32)))
}

fn fill(folder: &File, class: FILE_INFO_BY_HANDLE_CLASS, buffer: &mut [u8]) -> io::Result<()> {
    // SAFETY: The handle is open, and the buffer is passed with its length.
    unsafe {
        GetFileInformationByHandleEx(
            HANDLE(folder.as_raw_handle()),
            class,
            buffer.as_mut_ptr().cast(),
            buffer.len() as u32,
        )
    }
    .map_err(|_| io::Error::last_os_error())
}

// Both kinds of record begin with the same fields.
const NEXT: usize = offset_of!(FILE_FULL_DIR_INFO, NextEntryOffset);
const WRITTEN: usize = offset_of!(FILE_FULL_DIR_INFO, LastWriteTime);
const LOGICAL: usize = offset_of!(FILE_FULL_DIR_INFO, EndOfFile);
const ALLOCATED: usize = offset_of!(FILE_FULL_DIR_INFO, AllocationSize);
const ATTRIBUTES: usize = offset_of!(FILE_FULL_DIR_INFO, FileAttributes);
const NAME_LENGTH: usize = offset_of!(FILE_FULL_DIR_INFO, FileNameLength);
/// Reparse points store their tag in place of the size of extended attributes.
const REPARSE_TAG: usize = offset_of!(FILE_FULL_DIR_INFO, EaSize);
const _: () = assert!(REPARSE_TAG == offset_of!(FILE_ID_BOTH_DIR_INFO, EaSize));

/// One kind of directory record, and how to ask for it.
struct Layout {
    restart: FILE_INFO_BY_HANDLE_CLASS,
    next: FILE_INFO_BY_HANDLE_CLASS,
    id: Option<usize>,
    /// Start of the name, and so the size of everything before it.
    name: usize,
}

impl Layout {
    const IDS: Self = Self {
        restart: FileIdBothDirectoryRestartInfo,
        next: FileIdBothDirectoryInfo,
        id: Some(offset_of!(FILE_ID_BOTH_DIR_INFO, FileId)),
        name: offset_of!(FILE_ID_BOTH_DIR_INFO, FileName),
    };
    const FULL: Self = Self {
        restart: FileFullDirectoryRestartInfo,
        next: FileFullDirectoryInfo,
        id: None,
        name: offset_of!(FILE_FULL_DIR_INFO, FileName),
    };
}

fn read_u32(bytes: &[u8], offset: usize) -> u32 {
    let mut value = [0; 4];
    value.copy_from_slice(&bytes[offset..offset + 4]);
    u32::from_le_bytes(value)
}

fn read_u64(bytes: &[u8], offset: usize) -> u64 {
    let mut value = [0; 8];
    value.copy_from_slice(&bytes[offset..offset + 8]);
    u64::from_le_bytes(value)
}

/// Whether an entry leads somewhere else, as opposed to a cloud file or the like.
fn is_link(attributes: u32, tag: u32) -> bool {
    const NAME_SURROGATE: u32 = 0x2000_0000;
    // Following something unidentified could go round in circles.
    attributes & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0 && (tag == 0 || tag & NAME_SURROGATE != 0)
}

/// Converts from units of 100 ns since 1601. Zero stands for unknown in both.
fn unix_time(file_time: u64) -> u32 {
    let seconds = (file_time / 10_000_000).saturating_sub(11_644_473_600);
    u32::try_from(seconds).unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::super::plain;
    use super::*;
    use spaceviewer_core::{NodeId, SizeMetric};
    use std::collections::HashMap;
    use std::path::PathBuf;

    /// A new folder below the temporary directory, removed at the end.
    struct Temp(PathBuf);

    impl Temp {
        fn new(name: &str) -> Self {
            let name = format!("spaceviewer-{name}-{}", std::process::id());
            let path = std::fs::canonicalize(std::env::temp_dir())
                .unwrap()
                .join(name);
            std::fs::create_dir(&path).unwrap();
            Self(path)
        }
    }

    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn scans_a_folder() {
        let temp = Temp::new("scan");
        let root = &temp.0;
        std::fs::create_dir_all(root.join(r"one\two\three")).unwrap();
        std::fs::write(root.join(r"one\big.bin"), vec![1; 1 << 20]).unwrap();
        std::fs::hard_link(root.join(r"one\big.bin"), root.join(r"one\two\same.bin")).unwrap();
        std::fs::write(root.join("naïve 文件 😀.txt"), "hello").unwrap();
        std::fs::write(root.join("trailing dot."), "abc").unwrap();
        let mut long = root.join("long");
        for _ in 0..6 {
            long.push("x".repeat(60));
        }
        std::fs::create_dir_all(&long).unwrap();
        std::fs::write(long.join("deep.txt"), vec![0; 5000]).unwrap();
        let path = plain(root.to_str().unwrap());
        std::process::Command::new("cmd")
            .args(["/c", "mklink", "/J"])
            .args([format!(r"{path}\junction"), format!(r"{path}\one")])
            .output()
            .unwrap();
        // Emulators may lack junctions, unlike Windows.
        let linked = root.join("junction").exists();

        let progress = Progress::default();
        let outcome = scan(&path, true, &progress).unwrap();
        let tree = &outcome.tree;
        let find = |name: &str| tree.find(&format!(r"{path}\{name}")).unwrap();
        assert_eq!(outcome.method, Method::Folders);
        assert_eq!((outcome.denied, outcome.volume), (0, None));
        assert_eq!(tree.file_count(NodeId::ROOT), 5);
        assert_eq!(tree.dir_count(NodeId::ROOT), 3 + 7 + u32::from(linked));
        let expected = (1 << 20) + 5 + 3 + 5000;
        assert_eq!(tree.size(NodeId::ROOT, SizeMetric::Logical), expected);
        let allocated = tree.size(NodeId::ROOT, SizeMetric::Allocated);
        assert!((1 << 20..3 << 19).contains(&allocated), "{allocated}");
        assert_eq!(progress.bytes.load(Ordering::Relaxed), allocated);
        let links = [r"one\big.bin", r"one\two\same.bin"].map(&find);
        let extra = links.map(|id| tree.has_flag(id, flags::HARDLINK));
        assert_ne!(extra[0], extra[1]);
        let text = find("naïve 文件 😀.txt");
        assert_eq!(tree.size(text, SizeMetric::Logical), 5);
        assert!(process::now() - i64::from(tree.modified(text).unwrap()) < 600);
        assert!(tree.has_exact_path(text));
        if linked {
            let junction = find("junction");
            assert!(tree.has_flag(junction, flags::REPARSE));
            assert_eq!(tree.children(junction).count(), 0);
            // As the starting point, however, a link is followed.
            let target = scan(&format!(r"{path}\junction"), true, &Progress::default()).unwrap();
            assert_eq!(target.tree.file_count(NodeId::ROOT), 2);
        } else {
            println!("Junctions are not available here.");
        }
    }

    #[test]
    fn all_ways_of_listing_agree() {
        let temp = Temp::new("listing");
        // Enough to fill the buffer several times.
        for index in 0..3000 {
            let name = format!("{index:04}{}", "n".repeat(100));
            std::fs::write(temp.0.join(name), vec![0; index % 7]).unwrap();
        }
        std::fs::create_dir(temp.0.join("folder")).unwrap();
        let path = plain(temp.0.to_str().unwrap());
        let source = Source::inspect(&path).unwrap();
        let progress = Progress::default();
        let list = |api| {
            let mut lister = FolderLister::new(&path, &source, &progress);
            lister.api = api;
            let (mut batch, mut ids) = (Batch::new(0), Vec::new());
            lister.list(&path, &mut batch, &mut ids).unwrap();
            assert_eq!((batch.len(), ids.len()), (3001, 3001));
            if api == Api::Ids && source.ntfs {
                ids.sort_unstable();
                ids.dedup();
                assert_eq!(ids.len(), 3001);
            }
            batch.first_id = 1;
            let tree = Tree::from_batches("", flags::DIR, vec![batch]);
            let mut entries: Vec<_> = tree
                .children(NodeId::ROOT)
                .map(|id| {
                    (
                        tree.name(id).to_owned(),
                        tree.flags(id),
                        tree.size(id, SizeMetric::Logical),
                        tree.modified(id),
                    )
                })
                .collect();
            entries.sort_unstable();
            entries
        };
        let best = list(Api::Ids);
        assert_eq!(best, list(Api::Full));
        assert_eq!(best, list(Api::Find));
    }

    #[test]
    fn explains_failures() {
        let missing = scan(r"C:\does\not\exist", true, &Progress::default()).unwrap_err();
        assert!(matches!(missing, ScanError::Root(_)));
        assert!(!missing.to_string().contains("os error"));
        let progress = Progress::default();
        progress.cancel();
        let folder = std::env::var("SystemRoot").unwrap();
        let cancelled = scan(&folder, true, &progress);
        assert!(matches!(cancelled, Err(ScanError::Cancelled)));
    }

    #[test]
    #[ignore = "measures"]
    fn speed() {
        let progress = Progress::default();
        let done = std::sync::atomic::AtomicBool::new(false);
        std::thread::scope(|scope| {
            scope.spawn(|| {
                for second in 1.. {
                    std::thread::sleep(std::time::Duration::from_secs(1));
                    if done.load(Ordering::Relaxed) {
                        return;
                    }
                    if second % 10 == 0 {
                        let files = progress.files.load(Ordering::Relaxed);
                        let folders = progress.folders.load(Ordering::Relaxed);
                        println!("BENCH {second} s: {files} files, {folders} folders");
                    }
                }
            });
            let scanned = scan(r"C:\Windows", false, &progress).unwrap();
            done.store(true, Ordering::Relaxed);
            println!("BENCH cold total {:?}", scanned.elapsed);
        });
    }

    #[test]
    fn rejects_malformed_records() {
        let source = Source {
            ntfs: true,
            remote: false,
            cluster: 4096,
        };
        let progress = Progress::default();
        let mut lister = FolderLister::new("", &source, &progress);
        let mut buffer = vec![0; 512];
        let mut read = |next: u32, length: u32| {
            buffer[NEXT..][..4].copy_from_slice(&next.to_le_bytes());
            buffer[NAME_LENGTH..][..4].copy_from_slice(&length.to_le_bytes());
            let mut batch = Batch::new(0);
            let result = lister.read_records(&buffer, &Layout::IDS, &mut batch, &mut Vec::new());
            (result.map_err(|error| error.kind()), batch.len())
        };
        let malformed = Err(io::ErrorKind::InvalidData);
        assert_eq!(read(0, 0), (Ok(false), 0));
        assert_eq!(read(0, 8), (Ok(true), 1));
        assert_eq!(read(200, 8), (Ok(false), 1));
        assert_eq!(read(500, 8), (malformed, 1));
        assert_eq!(read(u32::MAX, 8), (malformed, 1));
        assert_eq!(read(0, u32::MAX), (malformed, 0));
    }

    #[test]
    fn interprets_metadata() {
        assert_eq!(unix_time(0), 0);
        assert_eq!(unix_time(133_801_632_000_000_000), 1_735_689_600);
        assert_eq!(unix_time(u64::MAX), 0);
        let reparse = FILE_ATTRIBUTE_REPARSE_POINT.0;
        for (tag, link) in [
            (0xA000_0003, true),
            (0xA000_000C, true),
            (0x9000_701A, false),
            (0x8000_0021, false),
        ] {
            assert_eq!(is_link(reparse, tag), link, "{tag:x}");
            assert!(!is_link(0, tag));
        }
    }

    /// Needs administrator rights, as on the build server.
    #[test]
    fn file_table_and_folders_agree() {
        let root = format!("{}\\", std::env::var("SystemDrive").unwrap());
        if !process::is_elevated() || !Source::inspect(&root).unwrap().ntfs {
            println!("Skipped: not an administrator, or not NTFS.");
            return;
        }
        let _ = process::enable_backup_privilege();
        let start = Instant::now();
        let whole = read_file_table(&root, &Progress::default()).unwrap();
        println!(
            "File table: {} files, {} folders, {} bytes in {:?}; the drive uses {:?}",
            whole.file_count(NodeId::ROOT),
            whole.dir_count(NodeId::ROOT),
            whole.size(NodeId::ROOT, SizeMetric::Allocated),
            start.elapsed(),
            drives::usage(&root).map(|(total, free)| total - free),
        );
        // Full of hard links, files that Windows compressed, and links to elsewhere.
        let path = format!("{}\\System32", std::env::var("SystemRoot").unwrap());
        let scanned = scan(&path, false, &Progress::default()).unwrap();
        let part = scanned.tree;
        let folder = whole.find(&path).unwrap();
        println!(
            "{path}: {} files in {:?} by folder, {} by file table",
            part.file_count(NodeId::ROOT),
            scanned.elapsed,
            whole.file_count(folder),
        );
        let twins: HashMap<_, _> = whole
            .descendants(folder)
            .map(|id| (whole.path(id), id))
            .collect();
        let (mut compared, mut wrong) = (0, 0);
        for id in part.descendants(NodeId::ROOT) {
            let path = part.path(id);
            let Some(&twin) = twins.get(&path) else {
                println!("  {path} is missing");
                wrong += 1;
                continue;
            };
            let either = |flag| part.has_flag(id, flag) || whole.has_flag(twin, flag);
            if part.is_dir(id) || either(flags::HARDLINK) || either(flags::DENIED) {
                continue;
            }
            compared += 1;
            let sizes = |tree: &Tree, id| {
                let logical = tree.size(id, SizeMetric::Logical);
                (logical, tree.size(id, SizeMetric::Allocated))
            };
            let (listed, recorded) = (sizes(&part, id), sizes(&whole, twin));
            // The smallest files fit into the file table and take up nothing beside it, but
            // listings give their length.
            let resident = recorded.1 == 0 && listed.1 <= 4096;
            if listed != recorded && !(resident && listed.0 == recorded.0) {
                wrong += 1;
                if wrong <= 20 {
                    println!("  {path}: {listed:?} by folder, {recorded:?} by file table");
                }
            }
        }
        println!("{compared} compared, {wrong} wrong");
        assert!(compared > 1000);
        assert!(wrong * 100 <= compared);
    }
}
