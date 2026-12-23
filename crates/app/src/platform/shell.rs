//! Actions carried out by the Windows shell: opening, showing, copying and deleting.

use super::drives::DriveKind;
use super::{describe, plain, process, verbatim};
use std::io::ErrorKind;
use std::mem::ManuallyDrop;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::Duration;
use windows::Win32::Foundation::{
    E_ABORT, ERROR_ACCESS_DENIED, ERROR_CANCELLED, ERROR_FILE_NOT_FOUND, ERROR_SHARING_VIOLATION,
    GlobalFree, HANDLE, HWND,
};
use windows::Win32::System::Com::{
    CLSCTX_ALL, CLSCTX_LOCAL_SERVER, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE,
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, IDispatch, IServiceProvider,
};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData,
};
use windows::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock};
use windows::Win32::System::Variant::{
    VARIANT, VARIANT_0, VARIANT_0_0, VARIANT_0_0_0, VT_BSTR, VT_I4,
};
use windows::Win32::UI::Shell::{
    COPYENGINE_E_ACCESS_DENIED_SRC, COPYENGINE_E_CANCELLED, COPYENGINE_E_PATH_NOT_FOUND_SRC,
    COPYENGINE_E_RECYCLE_BIN_NOT_FOUND, COPYENGINE_E_SHARING_VIOLATION_SRC,
    COPYENGINE_E_USER_CANCELLED, COPYENGINE_S_USER_IGNORED, CSIDL_DESKTOP, FOF_ALLOWUNDO,
    FOF_NO_CONNECTED_ELEMENTS, FOF_NOCONFIRMATION, FOF_WANTNUKEWARNING, FOLDERID_Profile,
    FOLDERID_ProgramData, FOLDERID_ProgramFiles, FOLDERID_ProgramFilesX86, FOLDERID_UserProfiles,
    FOLDERID_Windows, FileOperation, IFileOperation, IFileOperationProgressSink,
    IFileOperationProgressSink_Impl, ILFree, IShellBrowser, IShellDispatch2, IShellFolderViewDual,
    IShellItem, IShellWindows, KF_FLAG_DEFAULT, SEE_MASK_FLAG_NO_UI, SEE_MASK_INVOKEIDLIST,
    SEE_MASK_NOASYNC, SHCreateItemFromParsingName, SHELLEXECUTEINFOW, SHGetKnownFolderPath,
    SHOpenFolderAndSelectItems, SHParseDisplayName, SID_STopLevelBrowser, SVGIO_BACKGROUND,
    SWC_DESKTOP, SWFO_NEEDDISPATCH, ShellExecuteExW, ShellWindows, TSF_DELETE_RECYCLE_IF_POSSIBLE,
};
use windows::Win32::UI::WindowsAndMessaging::{ASFW_ANY, AllowSetForegroundWindow, SW_SHOWNORMAL};
use windows::core::{
    BSTR, GUID, HRESULT, HSTRING, Interface, PCWSTR, Ref, Result as WinResult, implement_decl,
};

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
    let folder = folder_of(launch.file).map(HSTRING::from);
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

/// The folder of a file, but nothing for a web address.
fn folder_of(path: &str) -> Option<&str> {
    let path = Path::new(path);
    path.is_absolute()
        .then(|| path.parent().and_then(Path::to_str))?
}

/// Shows a web page in the browser, which never gets the rights of this process.
pub fn browse(address: &str) -> Result<(), String> {
    if process::is_elevated() {
        open_from_desktop(address)
    } else {
        launch(&Launch::new(address)).map(drop)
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

/// Opens a file or folder as a double-click would, and never lends a file the administrator
/// rights of this process.
pub fn open(path: &str) -> Result<(), String> {
    check_path(path)?;
    if std::fs::metadata(verbatim(path)).is_ok_and(|data| data.is_dir()) {
        // Without the separator, `setup` would start a `setup.exe` beside it.
        let folder = format!("{}\\", path.trim_end_matches('\\'));
        launch(&Launch::new(&folder)).map(drop)
    } else if process::is_elevated() {
        open_from_desktop(path)
    } else {
        launch(&Launch::new(path)).map(drop)
    }
}

/// Opens a file with the rights that the desktop has.
fn open_from_desktop(path: &str) -> Result<(), String> {
    const PATIENCE: Duration = Duration::from_millis(500);
    let (sender, receiver) = mpsc::channel();
    let path = path.to_owned();
    // If there is no thread, the sender is dropped, which counts as a failure below.
    let _ = std::thread::Builder::new().spawn(move || {
        let _ = sender.send(launch_from_desktop(&path));
    });
    match receiver.recv_timeout(PATIENCE) {
        // Explorer only answers once the user has dealt with any prompt about the file.
        Ok(Ok(())) | Err(RecvTimeoutError::Timeout) => Ok(()),
        Ok(Err(_)) | Err(RecvTimeoutError::Disconnected) => {
            Err("It was not opened because it would run as administrator. \
                 Use \"Show in File Explorer\" and open it from there instead."
                .into())
        }
    }
}

/// Has the process that shows the desktop, which is not elevated, start a file.
fn launch_from_desktop(path: &str) -> WinResult<()> {
    let folder = folder_of(path);
    let (file, folder, empty) = (
        BSTR::from(path),
        BSTR::from(folder.unwrap_or_default()),
        BSTR::new(),
    );
    let _apartment = Apartment::enter();
    let mut window = 0;
    // SAFETY: COM is initialised, and all arguments are valid for the calls.
    unsafe {
        let windows: IShellWindows = CoCreateInstance(&ShellWindows, None, CLSCTX_LOCAL_SERVER)?;
        let desktop = windows.FindWindowSW(
            &number(CSIDL_DESKTOP as i32),
            &VARIANT::default(),
            SWC_DESKTOP,
            &mut window,
            SWFO_NEEDDISPATCH,
        )?;
        let browser: IShellBrowser = desktop
            .cast::<IServiceProvider>()?
            .QueryService(&SID_STopLevelBrowser)?;
        let background: IDispatch = browser
            .QueryActiveShellView()?
            .GetItemObject(SVGIO_BACKGROUND)?;
        let view: IShellFolderViewDual = background.cast()?;
        let shell: IShellDispatch2 = view.Application()?.cast()?;
        // Otherwise the program would open behind this one.
        let _ = AllowSetForegroundWindow(ASFW_ANY);
        shell.ShellExecute(
            &file,
            &text(&empty),
            &text(&folder),
            &text(&empty),
            &number(SW_SHOWNORMAL.0),
        )
    }
}

fn number(value: i32) -> VARIANT {
    VARIANT {
        Anonymous: VARIANT_0 {
            Anonymous: ManuallyDrop::new(VARIANT_0_0 {
                vt: VT_I4,
                Anonymous: VARIANT_0_0_0 { lVal: value },
                ..Default::default()
            }),
        },
    }
}

/// Only valid as long as `value`, which keeps owning the string.
fn text(value: &BSTR) -> VARIANT {
    // SAFETY: `ManuallyDrop` keeps the second owner from freeing the string.
    let value = ManuallyDrop::new(unsafe { BSTR::from_raw(value.as_ptr()) });
    VARIANT {
        Anonymous: VARIANT_0 {
            Anonymous: ManuallyDrop::new(VARIANT_0_0 {
                vt: VT_BSTR,
                Anonymous: VARIANT_0_0_0 { bstrVal: value },
                ..Default::default()
            }),
        },
    }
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

/// `owner` is the window that Windows records as the clipboard's owner.
pub fn copy_text(text: &str, owner: isize) -> Result<(), String> {
    const UNICODE_TEXT: u32 = 13;
    let units: Vec<u16> = text.encode_utf16().chain([0]).collect();
    open_clipboard(HWND(owner as *mut _))?;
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
fn open_clipboard(owner: HWND) -> Result<(), String> {
    let mut attempts = 0;
    loop {
        // SAFETY: Every success is followed by `CloseClipboard`.
        match unsafe { OpenClipboard(Some(owner)) } {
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

/// What became of an item that was to be deleted.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Disposed {
    pub left: Left,
    /// What to tell the user. Missing as well when they cancelled it themselves.
    pub problem: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Left {
    Nothing,
    /// Parts of a folder may be gone.
    Unsure,
    /// It was not touched.
    Everything,
}

const NOT_RECYCLABLE: &str =
    "This cannot be moved to the Recycle Bin. Use Delete permanently instead.";

/// Deletes a file or folder without asking again. Refuses everything that [`protection`] covers.
///
/// What was to be recycled is only ever deleted permanently if the user agrees to that when
/// Windows asks, for example because it is too large for the Recycle Bin.
///
/// Blocks until finished and shows progress and problems in windows owned by `owner`, so call
/// it on a thread of its own.
pub fn dispose(path: &str, how: Disposal, owner: isize) -> Disposed {
    let refusal = match protection(path) {
        Some(reason) => Some(reason.into()),
        None if how == Disposal::Recycle && is_remote(path) => Some(NOT_RECYCLABLE.into()),
        None => check_path(path).err(),
    };
    if refusal.is_some() {
        return Disposed {
            left: Left::Everything,
            problem: refusal,
        };
    }
    let _apartment = Apartment::enter();
    let log = Arc::new(Mutex::new(Log::default()));
    let result = delete(path, how, owner, &log);
    let log = *log.lock().unwrap_or_else(PoisonError::into_inner);
    let failure = log
        .failure
        .or(result.as_ref().err().map(|error| error.code()));
    let aborted = result.unwrap_or(false) || failure.is_some_and(is_cancellation);

    // Whether the item is still there is the best evidence, unless its drive went away.
    let finished = failure.is_none() && !aborted;
    if is_missing(path) && (finished || is_parent_available(path)) {
        let nuked = "Windows deleted it permanently instead of moving it to the Recycle Bin.";
        return Disposed {
            left: Left::Nothing,
            problem: log.nuked.then(|| nuked.into()),
        };
    }
    let failure = failure
        .filter(|&code| !is_cancellation(code))
        .map(describe_failure);
    let problem = match failure {
        Some(reason) if log.deleted > 0 => Some(format!("Only part of it was deleted. {reason}")),
        Some(reason) => Some(reason),
        None if log.deleted > 0 => Some("Only part of it was deleted.".into()),
        None if aborted => None,
        None => Some("Windows did not delete it.".into()),
    };
    Disposed {
        left: Left::Unsure,
        problem,
    }
}

/// Whether an item is on another computer. Windows has no Recycle Bin there, and deletes for
/// good without the warning it was told to give.
fn is_remote(path: &str) -> bool {
    let real = resolve(path).unwrap_or_else(|| plain(path));
    is_share(&real)
        || real
            .get(..3)
            .is_some_and(|root| DriveKind::of(root) == Some(DriveKind::Network))
}

/// Whether a path without the verbatim prefix names a server rather than something local.
fn is_share(path: &str) -> bool {
    path.strip_prefix(r"\\")
        .is_some_and(|rest| !rest.starts_with(r"?\") && !rest.starts_with(r".\"))
}

fn is_missing(path: &str) -> bool {
    std::fs::symlink_metadata(verbatim(path))
        .is_err_and(|error| error.kind() == ErrorKind::NotFound)
}

fn is_parent_available(path: &str) -> bool {
    Path::new(&verbatim(path))
        .parent()
        .is_some_and(|parent| std::fs::metadata(parent).is_ok())
}

/// Returns whether anything was skipped or cancelled.
fn delete(path: &str, how: Disposal, owner: isize, log: &Arc<Mutex<Log>>) -> WinResult<bool> {
    let mut flags = FOF_NOCONFIRMATION | FOF_NO_CONNECTED_ELEMENTS;
    if how == Disposal::Recycle {
        // Adding FOFX_RECYCLEONDELETE may do away with the warning.
        flags |= FOF_ALLOWUNDO | FOF_WANTNUKEWARNING;
    }
    let sink: IFileOperationProgressSink = Sink {
        how,
        log: Arc::clone(log),
    }
    .into();
    // SAFETY: COM is initialised, and all arguments are valid for the calls.
    unsafe {
        let operation: IFileOperation = CoCreateInstance(&FileOperation, None, CLSCTX_ALL)?;
        operation.SetOperationFlags(flags)?;
        if owner != 0 {
            operation.SetOwnerWindow(HWND(owner as *mut _))?;
        }
        let item: IShellItem = SHCreateItemFromParsingName(&HSTRING::from(path), None)?;
        operation.DeleteItem(&item, &sink)?;
        operation.PerformOperations()?;
        Ok(operation.GetAnyOperationsAborted()?.as_bool())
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
        COPYENGINE_E_RECYCLE_BIN_NOT_FOUND => return NOT_RECYCLABLE.into(),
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
    /// Windows undertook to recycle the item, or else to ask.
    recyclable: bool,
    /// Something is gone for good although Windows never undertook that.
    nuked: bool,
}

struct Sink {
    how: Disposal,
    log: Arc<Mutex<Log>>,
}

implement_decl! {
    impl Sink as Sink_Impl: [IFileOperationProgressSink]
}

type Item<'a> = Ref<'a, IShellItem>;

#[rustfmt::skip]
impl IFileOperationProgressSink_Impl for Sink_Impl {
    fn PreDeleteItem(&self, flags: u32, _: Item) -> WinResult<()> {
        if self.how == Disposal::Recycle {
            let mut log = self.log.lock().unwrap_or_else(PoisonError::into_inner);
            if flags & TSF_DELETE_RECYCLE_IF_POSSIBLE.0 as u32 == 0 {
                log.failure.get_or_insert(COPYENGINE_E_RECYCLE_BIN_NOT_FOUND);
                return Err(E_ABORT.into());
            }
            log.recyclable = true;
        }
        Ok(())
    }

    fn PostDeleteItem(&self, _: u32, _: Item, result: HRESULT, recycled: Item) -> WinResult<()> {
        let mut log = self.log.lock().unwrap_or_else(PoisonError::into_inner);
        if result.is_err() {
            log.failure.get_or_insert(result);
        } else if result != COPYENGINE_S_USER_IGNORED {
            log.deleted += 1;
            log.nuked |= self.how == Disposal::Recycle && recycled.is_none() && !log.recyclable;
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
    let check = |path: &str| {
        let boots = || is_on_boot_partition(path).then_some(STARTUP);
        places.protection(path).or_else(boots)
    };
    check(path).or_else(|| check(&resolve(path)?))
}

const STARTUP: &str = "Windows needs this to start.";

/// Whether an item belongs to what starts Windows from a partition of its own. Installation
/// media look the same, but those are removable and may be cleared.
fn is_on_boot_partition(path: &str) -> bool {
    boot_evidence(path).is_some_and(|(root, evidence)| {
        DriveKind::of(&root) == Some(DriveKind::Fixed)
            && evidence
                .iter()
                .any(|file| std::fs::symlink_metadata(verbatim(&format!("{root}{file}"))).is_ok())
    })
}

/// If `path` is in a folder that boot partitions have, the root of its drive and the items of
/// which one is there if this is such a partition.
fn boot_evidence(path: &str) -> Option<(String, &'static [&'static str])> {
    let path = fold(path);
    let (drive, rest) = split_drive(&path)?;
    let evidence: &[_] = match rest.split('\\').next()? {
        "efi" => &[r"EFI\Microsoft\Boot"],
        "boot" => &["bootmgr", r"Boot\BCD"],
        _ => return None,
    };
    Some((format!("{drive}\\"), evidence))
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

/// Splits a result of [`fold`] into a drive like `c:` and what follows its root.
fn split_drive(path: &str) -> Option<(&str, &str)> {
    path.split_once('\\').filter(|(drive, _)| drive.len() == 2)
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
        let path = fold(path);
        self.check(&path)
            .or_else(|| self.check(&self.behind_admin_share(&path)?))
    }

    /// The path that something in an administrative share like `\\server\c$` has on the server,
    /// whose folders are taken to be where they are on this computer.
    fn behind_admin_share(&self, path: &str) -> Option<String> {
        let (_, path) = path.strip_prefix(r"\\")?.split_once('\\')?;
        let (share, rest) = path.split_once('\\')?;
        match share.strip_suffix('$')? {
            "admin" => Some(format!(r"{}\{rest}", self.windows.first()?)),
            drive if drive.len() == 1 => Some(format!(r"{drive}:\{rest}")),
            _ => None,
        }
    }

    /// `path` must be a result of [`fold`].
    fn check(&self, path: &str) -> Option<&'static str> {
        // `c:`, `\\server` and `\\server\share`.
        let parts = path.split('\\').count();
        if parts < 2 || (path.starts_with(r"\\") && parts < 5) {
            return Some("A whole drive cannot be deleted.");
        }
        if self.windows.iter().any(|folder| is_within(path, folder)) {
            return Some("This is part of Windows.");
        }
        if self.containers.iter().any(|folder| folder == path) {
            return Some("Windows needs this folder. You can delete items inside it instead.");
        }
        let mut important = self.windows.iter().chain(&self.containers);
        if important.any(|folder| is_within(folder, path)) {
            return Some("This contains folders that Windows needs.");
        }
        let (drive, rest) = split_drive(path)?;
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
            r"\\pc\c$",
            r"\\pc\C$\Windows",
            r"\\pc\c$\Windows\System32\",
            r"\\?\UNC\pc\c$\Windows",
            r"\\pc\c$\Program Files",
            r"\\pc\c$\Users",
            r"\\pc\c$\pagefile.sys",
            r"\\pc\e$\pagefile.sys",
            r"\\pc\c$\Boot\BCD",
            r"\\pc\d$\Profiles",
            r"\\pc\ADMIN$",
            r"\\pc\admin$\System32",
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
            r"\\server\share\Windows",
            r"\\server\c\Windows",
            r"\\server\data$\Windows",
            r"\\pc\c$\Users\Other",
            r"\\pc\c$\Games\pagefile.sys",
            r"\\pc\d$\Boot",
            r"\\pc\c$\Windows.old",
            r"D:\Profiles\you",
        ] {
            assert_eq!(places.protection(path), None, "{path}");
        }
    }

    #[test]
    fn recognizes_folders_of_boot_partitions() {
        for path in [r"S:\EFI", r"s:\efi\Microsoft\Boot\bootmgfw.efi", "S:/EFI/"] {
            let (root, evidence) = boot_evidence(path).unwrap();
            assert_eq!((&*root, evidence.len()), (r"s:\", 1), "{path}");
        }
        for path in [r"\\?\S:\Boot", r"S:\boot\BCD"] {
            let (root, evidence) = boot_evidence(path).unwrap();
            assert_eq!((&*root, evidence.len()), (r"s:\", 2), "{path}");
        }
        for path in [
            "S:\\",
            r"S:\Bootcamp",
            r"S:\a\EFI",
            r"\\server\share\EFI",
            "",
        ] {
            assert!(boot_evidence(path).is_none(), "{path}");
        }
    }

    #[test]
    fn tells_shares_from_local_paths() {
        for path in [
            r"\\server\share\a",
            r"\\localhost\c$\a",
            r"\\?\UNC\server\share\a",
        ] {
            assert!(is_share(&plain(path)), "{path}");
        }
        let volume = r"\\?\Volume{4c1b02c1-d990-11dc-99ae-806e6f6e6963}\a";
        for path in [r"C:\a", r"\\?\C:\a", r"\\.\C:\a", volume] {
            assert!(!is_share(&plain(path)), "{path}");
        }
        assert!(!is_remote(&std::env::var("SystemRoot").unwrap()));
    }

    #[test]
    fn a_lost_drive_is_not_a_deletion() {
        let root = std::env::var("SystemRoot").unwrap();
        assert!(!is_missing(&root) && is_parent_available(&root));
        let missing = format!(r"{root}\does-not-exist");
        assert!(is_missing(&missing) && is_parent_available(&missing));
        assert!(!is_parent_available(&format!(r"{missing}\a")));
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
