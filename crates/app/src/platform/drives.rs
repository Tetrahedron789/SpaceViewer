//! Drives and paths.

use super::{from_wide, plain, suppress_error_dialogs, verbatim};
use std::sync::mpsc;
use std::time::{Duration, Instant};
use windows::Win32::Storage::FileSystem::{
    GetDiskFreeSpaceExW, GetDriveTypeW, GetLogicalDrives, GetVolumeInformationW,
};
use windows::Win32::System::WindowsProgramming::{
    DRIVE_CDROM, DRIVE_FIXED, DRIVE_RAMDISK, DRIVE_REMOTE, DRIVE_REMOVABLE,
};
use windows::core::HSTRING;

#[derive(Clone, Debug, PartialEq)]
pub struct Drive {
    /// Such as `C:\`.
    pub root: String,
    /// The volume label, or a description when it has none.
    pub label: String,
    pub kind: DriveKind,
    pub file_system: String,
    pub total: u64,
    pub free: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DriveKind {
    Fixed,
    Removable,
    Network,
    Optical,
    Ram,
}

impl DriveKind {
    pub(super) fn of(root: &str) -> Option<Self> {
        // SAFETY: The path is a valid string for the duration of the call.
        match unsafe { GetDriveTypeW(&HSTRING::from(root)) } {
            DRIVE_FIXED => Some(Self::Fixed),
            DRIVE_REMOVABLE => Some(Self::Removable),
            DRIVE_REMOTE => Some(Self::Network),
            DRIVE_CDROM => Some(Self::Optical),
            DRIVE_RAMDISK => Some(Self::Ram),
            _ => None,
        }
    }

    const fn describe(self) -> &'static str {
        match self {
            Self::Fixed => "Local Disk",
            Self::Removable => "USB Drive",
            Self::Network => "Network Drive",
            Self::Optical => "Disc Drive",
            Self::Ram => "RAM Disk",
        }
    }
}

/// How long an unreachable network drive may hold up [`list`].
const PATIENCE: Duration = Duration::from_secs(3);

/// Every drive that is ready for use, by letter.
pub fn list() -> Vec<Drive> {
    // SAFETY: Takes no arguments.
    let mask = unsafe { GetLogicalDrives() };
    let (sender, receiver) = mpsc::channel();
    for index in (0..26).filter(|index| mask & (1 << index) != 0) {
        let root = format!("{}:\\", char::from(b'A' + index));
        let sender = sender.clone();
        // A thread that gets stuck is left behind; it ends when Windows gives up on the drive.
        let _ = std::thread::Builder::new().spawn(move || {
            suppress_error_dialogs();
            let _ = sender.send(query(root));
        });
    }
    drop(sender);
    let deadline = Instant::now() + PATIENCE;
    let mut drives: Vec<_> = std::iter::from_fn(|| {
        receiver
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .ok()
    })
    .flatten()
    .collect();
    drives.sort_unstable_by(|a, b| a.root.cmp(&b.root));
    drives
}

fn query(root: String) -> Option<Drive> {
    let kind = DriveKind::of(&root)?;
    let (total, free) = usage(&root).filter(|&(total, _)| total > 0)?;
    let (mut label, mut file_system) = ([0; 261], [0; 261]);
    // SAFETY: The buffers are passed with their lengths.
    let _ = unsafe {
        GetVolumeInformationW(
            &HSTRING::from(&root),
            Some(&mut label),
            None,
            None,
            None,
            Some(&mut file_system),
        )
    };
    let mut label = from_wide(&label);
    if label.trim().is_empty() {
        label = kind.describe().into();
    }
    Some(Drive {
        root,
        label,
        kind,
        file_system: from_wide(&file_system),
        total,
        free,
    })
}

/// Total and free bytes of the volume that holds the folder `path`.
pub fn usage(path: &str) -> Option<(u64, u64)> {
    let mut path = verbatim(path);
    if !path.ends_with('\\') {
        path.push('\\');
    }
    let (mut total, mut free) = (0, 0);
    // SAFETY: Both results outlive the call.
    unsafe {
        GetDiskFreeSpaceExW(
            &HSTRING::from(path),
            None,
            Some(&mut total),
            Some(&mut free),
        )
    }
    .ok()?;
    // A disk quota lowers the total but not the free space.
    Some((total.max(free), free))
}

/// Whether `path` is the root of a drive, like `C:\`.
pub fn is_volume_root(path: &str) -> bool {
    matches!(path.as_bytes(), [letter, b':', b'\\'] if letter.is_ascii_alphabetic())
}

/// The customary spelling of the path of an existing folder, or `None` if there is no such
/// folder. Accepts what people type, paste or pass on a command line.
pub fn normalize(path: &str) -> Option<String> {
    suppress_error_dialogs();
    // A quoted `"C:\"` on a command line arrives as `C:"`.
    let path = plain(path.trim_matches(|c: char| c.is_whitespace() || c == '"'));
    if path.is_empty() {
        return None;
    }
    let mut path = match path.as_bytes() {
        [letter, b':'] if letter.is_ascii_alphabetic() => format!("{path}\\"),
        _ => std::path::absolute(&path).ok()?.to_str()?.to_owned(),
    };
    while path.ends_with('\\') && path.len() > 3 {
        path.pop();
    }
    let full = verbatim(&path);
    if !std::fs::metadata(&full).ok()?.is_dir() {
        return None;
    }
    // Use the capitals on disk, but do not replace links or mapped drives by their targets.
    if let Ok(canonical) = std::fs::canonicalize(&full) {
        let canonical = plain(&canonical.to_string_lossy());
        if canonical.to_lowercase() == path.to_lowercase() {
            path = canonical;
        }
    }
    if path.as_bytes().get(1) == Some(&b':') {
        path[..1].make_ascii_uppercase();
    }
    Some(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognizes_volume_roots() {
        assert!(is_volume_root(r"C:\") && is_volume_root(r"z:\"));
        for path in ["", "C:", "C:/", r"C:\a", r"\\s\s", r"1:\"] {
            assert!(!is_volume_root(path), "{path}");
        }
    }

    #[test]
    fn lists_the_system_drive() {
        let root = format!("{}\\", std::env::var("SystemDrive").unwrap());
        let drives = list();
        let drive = drives.iter().find(|drive| drive.root == root).unwrap();
        assert_eq!(drive.kind, DriveKind::Fixed);
        assert!(drive.free < drive.total && !drive.label.is_empty());
        assert!(!drive.file_system.is_empty());
        let (total, _) = usage(&std::env::var("SystemRoot").unwrap()).unwrap();
        assert_eq!(total, drive.total);
        assert_eq!(usage(r"C:\does\not\exist"), None);
    }

    #[test]
    fn normalizes_folders() {
        let base = std::env::temp_dir().join(format!("spaceviewer-Norm-{}", std::process::id()));
        std::fs::create_dir_all(base.join("Sub Folder")).unwrap();
        std::fs::write(base.join("file"), "").unwrap();
        let resolved = std::fs::canonicalize(&base).unwrap();
        let resolved = plain(resolved.to_str().unwrap());
        let folder = format!("{resolved}\\Sub Folder");
        for input in [
            folder.clone(),
            folder.to_lowercase(),
            folder.to_uppercase(),
            folder.replace('\\', "/"),
            format!("{folder}\\\\"),
            format!(" \"{folder}\\\" "),
            format!("{folder}\""),
            format!("{resolved}\\.\\x\\..\\Sub Folder"),
            verbatim(&folder),
        ] {
            assert_eq!(normalize(&input).as_deref(), Some(&*folder), "{input}");
        }
        for input in ["", "  ", "\"\"", "C:\\?", "*"] {
            assert_eq!(normalize(input), None, "{input}");
        }
        assert_eq!(normalize(&format!("{resolved}\\file")), None);
        assert_eq!(normalize(&format!("{resolved}\\missing")), None);
        for input in ["c:", "C:\\", "c:/", "C:\"", "\"c:\\\""] {
            assert_eq!(normalize(input).as_deref(), Some("C:\\"), "{input}");
        }
        let current = std::env::current_dir().unwrap();
        assert_eq!(
            normalize(".").unwrap().to_lowercase(),
            current.to_str().unwrap().to_lowercase()
        );
        std::fs::remove_dir_all(base).unwrap();
    }
}
