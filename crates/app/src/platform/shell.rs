//! Actions carried out by the Windows shell: opening, showing, copying and deleting.

use super::{describe, plain, verbatim};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::Duration;
use windows::Win32::Foundation::{
    ERROR_ACCESS_DENIED, ERROR_CANCELLED, ERROR_FILE_NOT_FOUND, ERROR_SHARING_VIOLATION,
    GlobalFree, HANDLE, HWND,
};
use windows::Win32::System::Com::{
    CLSCTX_ALL, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoCreateInstance, CoInitializeEx,
    CoTaskMemFree, CoUninitialize,
};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData,
};
use windows::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock};
use windows::Win32::UI::Shell::{
    COPYENGINE_E_ACCESS_DENIED_SRC, COPYENGINE_E_CANCELLED, COPYENGINE_E_PATH_NOT_FOUND_SRC,
    COPYENGINE_E_SHARING_VIOLATION_SRC, COPYENGINE_E_USER_CANCELLED, COPYENGINE_S_USER_IGNORED,
    FOF_ALLOWUNDO, FOF_NO_CONNECTED_ELEMENTS, FOF_NOCONFIRMATION, FOF_WANTNUKEWARNING,
    FOFX_RECYCLEONDELETE, FOLDERID_Profile, FOLDERID_ProgramData, FOLDERID_ProgramFiles,
    FOLDERID_ProgramFilesX86, FOLDERID_UserProfiles, FOLDERID_Windows, FileOperation,
    IFileOperation, IFileOperationProgressSink, IFileOperationProgressSink_Impl, ILFree,
    IShellItem, KF_FLAG_DEFAULT, SEE_MASK_FLAG_NO_UI, SEE_MASK_INVOKEIDLIST, SEE_MASK_NOASYNC,
    SHCreateItemFromParsingName, SHELLEXECUTEINFOW, SHGetKnownFolderPath,
    SHOpenFolderAndSelectItems, SHParseDisplayName, ShellExecuteExW,
};
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
use windows::core::{GUID, HRESULT, HSTRING, PCWSTR, Ref, Result as WinResult, implement_decl};

/// Keeps COM available on this thread, which becomes a single-threaded apartment unless it
/// already is something else.
struct Apartment(bool);

impl Apartment {
    fn enter() -> Self {
        // SAFETY: Balanced by `drop` if it succeeds.
        let result =
            unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) };
        Self(result.is_ok())
    }
}

impl Drop for Apartment {
    fn drop(&mut self) {
        if self.0 {
            // SAFETY: Balances the successful call in `enter`, on the same thread.
            unsafe { CoUninitialize() };
        }
    }
}

/// One call of `ShellExecuteEx`.
pub(super) struct Launch<'a> {
    /// `None` for whatever a double-click does.
    pub verb: Option<&'a str>,
    pub file: &'a str,
    pub arguments: &'a str,
    pub mask: u32,
}

impl<'a> Launch<'a> {
    pub fn new(file: &'a str) -> Self {
        Self {
            verb: None,
            file,
            arguments: "",
            mask: 0,
        }
    }
}

/// `Ok(false)` means that the user cancelled, for example at the administrator prompt.
pub(super) fn launch(launch: &Launch) -> Result<bool, String> {
    let _apartment = Apartment::enter();
    let verb = launch.verb.map(HSTRING::from);
    let file = HSTRING::from(launch.file);
    let arguments = HSTRING::from(launch.arguments);
    let folder = Path::new(launch.file).parent().map(HSTRING::from);
    let pointer = |text: &Option<HSTRING>| {
        text.as_ref()
            .map_or(PCWSTR::null(), |text| PCWSTR(text.as_ptr()))
    };
    let mut info = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: launch.mask | SEE_MASK_NOASYNC | SEE_MASK_FLAG_NO_UI,
        lpVerb: pointer(&verb),
        lpFile: PCWSTR(file.as_ptr()),
        lpParameters: PCWSTR(arguments.as_ptr()),
        lpDirectory: pointer(&folder),
        nShow: SW_SHOWNORMAL.0,
        ..Default::default()
    };
    // SAFETY: The structure announces its size, and its strings outlive the call.
    match unsafe { ShellExecuteExW(&mut info) } {
        Ok(()) => Ok(true),
        Err(error) if error.code() == ERROR_CANCELLED.to_hresult() => Ok(false),
        Err(error) => Err(describe(error.code())),
    }
}

/// Refuses paths that the shell would silently take for a different file, because it drops
/// trailing dots and spaces and reserves names like `aux`.
fn check_path(path: &str) -> Result<(), String> {
    match std::path::absolute(path) {
        Ok(same) if same.as_os_str() == path => Ok(()),
        _ => Err("Windows cannot work with an item of this name.".into()),
    }
}

/// Opens a file or folder as a double-click would.
pub fn open(path: &str) -> Result<(), String> {
    check_path(path)?;
    launch(&Launch::new(path)).map(drop)
}

/// Shows an item selected in its folder in File Explorer.
pub fn reveal(path: &str) -> Result<(), String> {
    check_path(path)?;
    let _apartment = Apartment::enter();
    let mut item = std::ptr::null_mut();
    // SAFETY: `item` receives a list that is valid until it is freed right after its last use.
    unsafe {
        SHParseDisplayName(&HSTRING::from(path), None, &mut item, 0, None)
            .and_then(|()| {
                let result = SHOpenFolderAndSelectItems(item, None, 0);
                ILFree(Some(item));
                result
            })
            .map_err(|error| describe(error.code()))
    }
}

/// Shows the property sheet of an item.
///
/// Its window belongs to this process, so call this on a thread that keeps handling messages.
pub fn properties(path: &str) -> Result<(), String> {
    check_path(path)?;
    launch(&Launch {
        verb: Some("properties"),
        mask: SEE_MASK_INVOKEIDLIST,
        ..Launch::new(path)
    })
    .map(drop)
}

pub fn copy_text(text: &str) -> Result<(), String> {
    const UNICODE_TEXT: u32 = 13;
    let units: Vec<u16> = text.encode_utf16().chain([0]).collect();
    open_clipboard()?;
    // SAFETY: The clipboard is open. The memory is as large as what is copied into it, and
    // belongs to the clipboard once handed over, or else is freed here.
    let result = unsafe {
        EmptyClipboard()
            .and_then(|()| GlobalAlloc(GMEM_MOVEABLE, size_of_val(units.as_slice())))
            .and_then(|memory| {
                let target = GlobalLock(memory);
                let result = if target.is_null() {
                    Err(windows::core::Error::from_thread())
                } else {
                    std::ptr::copy_nonoverlapping(units.as_ptr(), target.cast(), units.len());
                    // Reports the lock count reaching zero as a failure without a reason.
                    let _ = GlobalUnlock(memory);
                    SetClipboardData(UNICODE_TEXT, Some(HANDLE(memory.0)))
                };
                if result.is_err() {
                    let _ = GlobalFree(Some(memory));
                }
                result
            })
    };
    // SAFETY: Balances `open_clipboard`.
    let _ = unsafe { CloseClipboard() };
    result.map(drop).map_err(|error| describe(error.code()))
}

/// Other programs may hold the clipboard for a moment.
fn open_clipboard() -> Result<(), String> {
    let mut attempts = 0;
    loop {
        // SAFETY: Every success is followed by `CloseClipboard`.
        match unsafe { OpenClipboard(None) } {
            Ok(()) => return Ok(()),
            Err(_) if attempts < 10 => {
                attempts += 1;
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(_) => return Err("Another program is using the clipboard.".into()),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Disposal {
    Recycle,
    Permanent,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Disposed {
    Done,
    /// The user changed their mind, and nothing was deleted.
    Cancelled,
}

/// Deletes a file or folder without asking again, except when something cannot be recycled.
/// Refuses everything that [`protection`] covers.
///
/// Blocks until finished and shows progress and problems in windows owned by `owner`, so call
/// it on a thread of its own. After an error, part of a folder may be gone.
pub fn dispose(path: &str, how: Disposal, owner: isize) -> Result<Disposed, String> {
    if let Some(reason) = protection(path) {
        return Err(reason.into());
    }
    check_path(path)?;
    let _apartment = Apartment::enter();
    let log = Arc::new(Mutex::new(Log::default()));
    let (result, aborted) =
        delete(path, how, owner, &log).map_err(|error| describe(error.code()))?;

    // Whether the item is still there is the best evidence.
    if std::fs::symlink_metadata(verbatim(path)).is_err() {
        return Ok(Disposed::Done);
    }
    let Log { deleted, failure } = *log.lock().unwrap_or_else(PoisonError::into_inner);
    let failure = failure
        .or(result.err().map(|error| error.code()))
        .filter(|&code| !is_cancellation(code))
        .map(describe_failure);
    match failure {
        Some(reason) if deleted > 0 => Err(format!("Only part of it was deleted. {reason}")),
        Some(reason) => Err(reason),
        None if deleted > 0 => Err("Only part of it was deleted.".into()),
        None if aborted => Ok(Disposed::Cancelled),
        None => Err("Windows did not delete it.".into()),
    }
}

/// Returns the overall result and whether anything was skipped or cancelled.
fn delete(
    path: &str,
    how: Disposal,
    owner: isize,
    log: &Arc<Mutex<Log>>,
) -> WinResult<(WinResult<()>, bool)> {
    let mut flags = FOF_NOCONFIRMATION | FOF_NO_CONNECTED_ELEMENTS;
    if how == Disposal::Recycle {
        flags |= FOFX_RECYCLEONDELETE | FOF_ALLOWUNDO | FOF_WANTNUKEWARNING;
    }
    let sink: IFileOperationProgressSink = Sink(Arc::clone(log)).into();
    // SAFETY: COM is initialised, and all arguments are valid for the calls.
    unsafe {
        let operation: IFileOperation = CoCreateInstance(&FileOperation, None, CLSCTX_ALL)?;
        operation.SetOperationFlags(flags)?;
        if owner != 0 {
            operation.SetOwnerWindow(HWND(owner as *mut _))?;
        }
        let item: IShellItem = SHCreateItemFromParsingName(&HSTRING::from(path), None)?;
        operation.DeleteItem(&item, &sink)?;
        let result = operation.PerformOperations();
        let aborted = operation.GetAnyOperationsAborted()?.as_bool();
        Ok((result, aborted))
    }
}

fn is_cancellation(code: HRESULT) -> bool {
    [
        COPYENGINE_E_USER_CANCELLED,
        COPYENGINE_E_CANCELLED,
        ERROR_CANCELLED.to_hresult(),
    ]
    .contains(&code)
}

/// The shell's own error codes come without a description.
fn describe_failure(code: HRESULT) -> String {
    describe(match code {
        COPYENGINE_E_ACCESS_DENIED_SRC => ERROR_ACCESS_DENIED.to_hresult(),
        COPYENGINE_E_SHARING_VIOLATION_SRC => ERROR_SHARING_VIOLATION.to_hresult(),
        COPYENGINE_E_PATH_NOT_FOUND_SRC => ERROR_FILE_NOT_FOUND.to_hresult(),
        other => other,
    })
}

/// What happened to the individual files of one operation.
#[derive(Clone, Copy, Default)]
struct Log {
    deleted: u64,
    failure: Option<HRESULT>,
}

struct Sink(Arc<Mutex<Log>>);

implement_decl! {
    impl Sink as Sink_Impl: [IFileOperationProgressSink]
}

type Item<'a> = Ref<'a, IShellItem>;

#[rustfmt::skip]
impl IFileOperationProgressSink_Impl for Sink_Impl {
    fn PostDeleteItem(&self, _: u32, _: Item, result: HRESULT, _: Item) -> WinResult<()> {
        let mut log = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if result.is_err() {
            log.failure.get_or_insert(result);
        } else if result != COPYENGINE_S_USER_IGNORED {
            log.deleted += 1;
        }
        Ok(())
    }

    fn StartOperations(&self) -> WinResult<()> { Ok(()) }
    fn FinishOperations(&self, _: HRESULT) -> WinResult<()> { Ok(()) }
    fn PreRenameItem(&self, _: u32, _: Item, _: &PCWSTR) -> WinResult<()> { Ok(()) }
    fn PostRenameItem(&self, _: u32, _: Item, _: &PCWSTR, _: HRESULT, _: Item) -> WinResult<()> { Ok(()) }
    fn PreMoveItem(&self, _: u32, _: Item, _: Item, _: &PCWSTR) -> WinResult<()> { Ok(()) }
    fn PostMoveItem(&self, _: u32, _: Item, _: Item, _: &PCWSTR, _: HRESULT, _: Item) -> WinResult<()> { Ok(()) }
    fn PreCopyItem(&self, _: u32, _: Item, _: Item, _: &PCWSTR) -> WinResult<()> { Ok(()) }
    fn PostCopyItem(&self, _: u32, _: Item, _: Item, _: &PCWSTR, _: HRESULT, _: Item) -> WinResult<()> { Ok(()) }
    fn PreDeleteItem(&self, _: u32, _: Item) -> WinResult<()> { Ok(()) }
    fn PreNewItem(&self, _: u32, _: Item, _: &PCWSTR) -> WinResult<()> { Ok(()) }
    fn PostNewItem(&self, _: u32, _: Item, _: &PCWSTR, _: &PCWSTR, _: u32, _: HRESULT, _: Item) -> WinResult<()> { Ok(()) }
    fn UpdateProgress(&self, _: u32, _: u32) -> WinResult<()> { Ok(()) }
    fn ResetTimer(&self) -> WinResult<()> { Ok(()) }
    fn PauseTimer(&self) -> WinResult<()> { Ok(()) }
    fn ResumeTimer(&self) -> WinResult<()> { Ok(()) }
}

/// Why this program will not delete `path`, if it will not.
pub fn protection(path: &str) -> Option<&'static str> {
    static PLACES: OnceLock<Places> = OnceLock::new();
    let places = PLACES.get_or_init(Places::locate);
    places
        .protection(path)
        .or_else(|| places.protection(&resolve(path)?))
}

/// The path with short names, links and substituted drives resolved, except that a link at the
/// very end stands for itself.
fn resolve(path: &str) -> Option<String> {
    let full = PathBuf::from(verbatim(path));
    let resolved = if std::fs::symlink_metadata(&full).ok()?.is_symlink() {
        std::fs::canonicalize(full.parent()?)
            .ok()?
            .join(full.file_name()?)
    } else {
        std::fs::canonicalize(&full).ok()?
    };
    Some(plain(resolved.to_str()?))
}

/// Folders that must survive, as produced by [`fold`].
struct Places {
    windows: Vec<String>,
    /// Not to be deleted themselves, though what is inside may be.
    containers: Vec<String>,
    /// Like `c:`.
    system_drive: String,
}

/// A form in which equal paths are equal strings.
fn fold(path: &str) -> String {
    plain(&path.replace('/', "\\"))
        .trim_end_matches(['\\', '.', ' '])
        .to_lowercase()
}

/// Both must be results of [`fold`].
fn is_within(path: &str, folder: &str) -> bool {
    path.strip_prefix(folder)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with('\\'))
}

impl Places {
    fn locate() -> Self {
        let find = |folders: &[GUID], variables: &[&str]| -> Vec<String> {
            folders
                .iter()
                .filter_map(known_folder)
                .chain(variables.iter().filter_map(|name| std::env::var(name).ok()))
                .map(|path| fold(&path))
                .filter(|path| !path.is_empty())
                .collect()
        };
        let windows = find(&[FOLDERID_Windows], &["SystemRoot"]);
        let system_drive = windows.first().and_then(|path| path.get(..2));
        Self {
            system_drive: system_drive.unwrap_or("c:").into(),
            windows,
            containers: find(
                &[
                    FOLDERID_ProgramFiles,
                    FOLDERID_ProgramFilesX86,
                    FOLDERID_ProgramData,
                    FOLDERID_UserProfiles,
                    FOLDERID_Profile,
                ],
                &[
                    "ProgramFiles",
                    "ProgramFiles(x86)",
                    "ProgramW6432",
                    "ProgramData",
                    "USERPROFILE",
                ],
            ),
        }
    }

    fn protection(&self, path: &str) -> Option<&'static str> {
        const STARTUP: &str = "Windows needs this to start.";
        let path = fold(path);
        // `c:`, `\\server` and `\\server\share`.
        let parts = path.split('\\').count();
        if parts < 2 || (path.starts_with(r"\\") && parts < 5) {
            return Some("A whole drive cannot be deleted.");
        }
        if self.windows.iter().any(|folder| is_within(&path, folder)) {
            return Some("This is part of Windows.");
        }
        if self.containers.contains(&path) {
            return Some("Windows needs this folder. You can delete items inside it instead.");
        }
        let mut important = self.windows.iter().chain(&self.containers);
        if important.any(|folder| is_within(folder, &path)) {
            return Some("This contains folders that Windows needs.");
        }
        let (drive, rest) = path
            .split_once('\\')
            .filter(|(drive, _)| drive.len() == 2)?;
        let (top, below) = rest.split_once('\\').unwrap_or((rest, ""));
        // Ignores the name of an alternate data stream.
        match top.split(':').next().unwrap_or(top) {
            "pagefile.sys" | "hiberfil.sys" | "swapfile.sys" => {
                Some("Windows uses this file and manages its size itself.")
            }
            "system volume information" => {
                Some("Windows keeps restore points and other system data here.")
            }
            "$recycle.bin" if below.is_empty() => {
                Some("This is the Recycle Bin. Empty it instead.")
            }
            "$mft" | "$mftmirr" | "$logfile" | "$volume" | "$attrdef" | "$bitmap" | "$boot"
            | "$badclus" | "$secure" | "$upcase" | "$extend" => {
                Some("This is part of the file system itself.")
            }
            "bootmgr" | "bootnxt" | "ntldr" | "ntdetect.com" | "boot.ini" => Some(STARTUP),
            "boot" | "efi" | "recovery" if drive == self.system_drive => Some(STARTUP),
            _ => None,
        }
    }
}

fn known_folder(id: &GUID) -> Option<String> {
    // SAFETY: The string is valid until freed, which the caller has to do.
    unsafe {
        let path = SHGetKnownFolderPath(id, KF_FLAG_DEFAULT, None).ok()?;
        let text = path.to_string().ok();
        CoTaskMemFree(Some(path.0.cast()));
        text
    }
}

// Deleting is deliberately not exercised here: these tests only cover the decision.
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn protects_what_windows_needs() {
        let places = Places {
            windows: vec![r"c:\windows".into()],
            containers: [
                r"c:\program files",
                r"c:\program files (x86)",
                r"c:\users",
                r"c:\users\me",
                r"d:\profiles\me",
            ]
            .map(String::from)
            .into(),
            system_drive: "c:".into(),
        };
        for path in [
            "",
            "C:",
            "C:\\",
            r"\\?\C:\",
            r"\\server",
            r"\\server\share",
            r"\\server\share\",
            r"\\?\UNC\server\share",
            r"C:\WINDOWS",
            r"C:\Windows\",
            r"C:\Windows.",
            "C:/Windows/System32",
            r"\\?\C:\Windows\Temp\a.txt",
            r"C:\Program Files",
            r"c:\program files (X86)\",
            r"C:\Users",
            r"C:\Users\Me",
            r"D:\Profiles",
            r"C:\pagefile.sys",
            r"E:\PageFile.sys",
            r"C:\System Volume Information\tracking.log",
            r"D:\$RECYCLE.BIN",
            r"C:\$MFT",
            r"C:\$Extend\$UsnJrnl",
            r"C:\$BadClus:$Bad",
            r"C:\bootmgr",
            r"C:\Boot\BCD",
            r"C:\Recovery",
        ] {
            assert!(places.protection(path).is_some(), "{path}");
        }
        for path in [
            r"C:\Windows.old",
            r"C:\Windowsill\System32",
            r"C:\Program Files\App",
            r"C:\Users\Me\Downloads",
            r"C:\Users\Other",
            r"C:\Games\pagefile.sys",
            r"D:\Recovery",
            r"D:\$Recycle.Bin\S-1-5-21\$R1.zip",
            r"C:\$WINDOWS.~BT",
            r"\\server\share\folder",
            r"D:\Profiles\you",
        ] {
            assert_eq!(places.protection(path), None, "{path}");
        }
    }

    #[test]
    fn finds_the_real_places() {
        for variable in ["SystemRoot", "ProgramFiles", "USERPROFILE", "SystemDrive"] {
            let path = std::env::var(variable).unwrap();
            assert!(protection(&path).is_some(), "{path}");
            assert!(protection(&path.to_uppercase()).is_some(), "{path}");
        }
    }

    #[test]
    fn refuses_ambiguous_names() {
        for path in [r"C:\a\b.txt", r"C:\", r"\\server\share\a"] {
            assert!(check_path(path).is_ok(), "{path}");
        }
        for path in [r"C:\a.", r"C:\a ", r"C:\a\..\b", "a", "C:/a"] {
            assert!(check_path(path).is_err(), "{path}");
        }
    }
}
