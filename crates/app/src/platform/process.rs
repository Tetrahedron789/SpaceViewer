//! Questions about, and actions on, this process and its windows.

use super::shell::{self, Launch};
use std::mem::ManuallyDrop;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::{SystemTime, UNIX_EPOCH};
use windows::Win32::Foundation::{CloseHandle, HANDLE, HWND, LPARAM, WPARAM};
use windows::Win32::Security::{
    AdjustTokenPrivileges, GetTokenInformation, LUID_AND_ATTRIBUTES, LookupPrivilegeValueW,
    SE_BACKUP_NAME, SE_PRIVILEGE_ENABLED, TOKEN_ACCESS_MASK, TOKEN_ADJUST_PRIVILEGES,
    TOKEN_ELEVATION, TOKEN_PRIVILEGES, TOKEN_QUERY, TokenElevation,
};
use windows::Win32::Storage::EnhancedStorage::{
    PKEY_AppUserModel_ID, PKEY_AppUserModel_RelaunchCommand,
    PKEY_AppUserModel_RelaunchDisplayNameResource, PKEY_AppUserModel_RelaunchIconResource,
};
use windows::Win32::System::Com::StructuredStorage::{
    PROPVARIANT, PROPVARIANT_0, PROPVARIANT_0_0, PROPVARIANT_0_0_0,
};
use windows::Win32::System::LibraryLoader::{
    GetModuleHandleW, LOAD_WITH_ALTERED_SEARCH_PATH, LoadLibraryExW,
};
use windows::Win32::System::Threading::{CreateMutexW, GetCurrentProcess, OpenProcessToken};
use windows::Win32::System::Variant::VT_LPWSTR;
use windows::Win32::UI::HiDpi::{GetDpiForWindow, GetSystemMetricsForDpi};
use windows::Win32::UI::Shell::PropertiesSystem::{IPropertyStore, SHGetPropertyStoreForWindow};
use windows::Win32::UI::WindowsAndMessaging::{
    ICON_BIG, ICON_SMALL, IMAGE_ICON, LR_DEFAULTCOLOR, LoadImageW, MB_ICONERROR, MessageBoxW,
    SM_CXICON, SM_CXSMICON, SPI_GETCLIENTAREAANIMATION, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS,
    SendMessageW, SystemParametersInfoW, WM_SETICON,
};
use windows::core::{BOOL, HSTRING, Owned, PCWSTR, PWSTR, Result, w};

static PORTABLE: OnceLock<PathBuf> = OnceLock::new();

/// Takes note of the single file (`crates/portable`) that started this program, if one did.
///
/// Call this before there are other threads.
pub fn adopt_portable() {
    const VARIABLE: &str = "SPACEVIEWER_PORTABLE";
    if let Some(path) = std::env::var_os(VARIABLE) {
        // Programs started from here must not take themselves for that file.
        // SAFETY: There are no other threads yet.
        unsafe { std::env::remove_var(VARIABLE) };
        let path = PathBuf::from(path);
        if path.is_file() {
            let _ = PORTABLE.set(path);
        }
    }
}

/// Loads the library through which the interface finds its parts on Windows 10 before version 1903
/// and on Windows Server 2019. Newer versions of Windows read the manifest themselves.
///
/// Call this before anything of the interface is used.
pub fn load_runtime() -> Result<()> {
    let path = std::env::current_exe()?.with_file_name("Microsoft.WindowsAppRuntime.dll");
    // Builds without the packaged runtime have no such file; the interface library reports that.
    if path.is_file() {
        // SAFETY: The path is complete, and the library stays loaded until the process ends.
        unsafe {
            LoadLibraryExW(
                &HSTRING::from(path.as_path()),
                None,
                LOAD_WITH_ALTERED_SEARCH_PATH,
            )?
        };
    }
    Ok(())
}

/// The single file that the user keeps, if this program came out of one.
pub fn portable() -> Option<&'static Path> {
    PORTABLE.get().map(PathBuf::as_path)
}

/// Access token of this process.
struct Token(HANDLE);

impl Token {
    fn open(access: TOKEN_ACCESS_MASK) -> Result<Self> {
        let mut token = HANDLE::default();
        // SAFETY: `token` outlives the call; the pseudo handle of this process needs no closing.
        unsafe { OpenProcessToken(GetCurrentProcess(), access, &mut token) }?;
        Ok(Self(token))
    }
}

impl Drop for Token {
    fn drop(&mut self) {
        // SAFETY: This value owns the handle.
        let _ = unsafe { CloseHandle(self.0) };
    }
}

/// Lets the installer see that the application is running (`AppMutex` in `installer.iss`), as long
/// as the result is kept.
pub fn announce() -> Option<Owned<HANDLE>> {
    // SAFETY: The name is a constant, and nothing else closes the new handle.
    unsafe {
        CreateMutexW(None, false, w!("SpaceViewer-6F0C7C1E"))
            .ok()
            .map(|handle| Owned::new(handle))
    }
}

pub fn is_elevated() -> bool {
    let query = || -> Result<bool> {
        let token = Token::open(TOKEN_QUERY)?;
        let mut elevation = TOKEN_ELEVATION::default();
        let mut size = size_of::<TOKEN_ELEVATION>() as u32;
        // SAFETY: The buffer is a TOKEN_ELEVATION of the given size, as this class requires.
        unsafe {
            GetTokenInformation(
                token.0,
                TokenElevation,
                Some((&raw mut elevation).cast()),
                size,
                &mut size,
            )
        }?;
        Ok(elevation.TokenIsElevated != 0)
    };
    query().unwrap_or(false)
}

/// Lets this process list folders whatever their permissions say. Only administrators can.
pub(super) fn enable_backup_privilege() -> Result<()> {
    let token = Token::open(TOKEN_ADJUST_PRIVILEGES | TOKEN_QUERY)?;
    let mut privileges = TOKEN_PRIVILEGES {
        PrivilegeCount: 1,
        Privileges: [LUID_AND_ATTRIBUTES {
            Attributes: SE_PRIVILEGE_ENABLED,
            ..Default::default()
        }],
    };
    // SAFETY: Both calls only access `privileges`, which holds the one entry it announces.
    unsafe {
        LookupPrivilegeValueW(None, SE_BACKUP_NAME, &mut privileges.Privileges[0].Luid)?;
        AdjustTokenPrivileges(token.0, false, Some(&privileges), 0, None, None)
    }
}

/// Starts this program again as administrator, optionally on a folder.
///
/// `Ok(false)` means that the user declined.
pub fn relaunch_elevated(path: Option<&str>) -> std::result::Result<bool, String> {
    let program = match portable() {
        Some(program) => program.to_owned(),
        None => std::env::current_exe().map_err(|error| super::describe_io(&error))?,
    };
    let arguments = path.map(quote).unwrap_or_default();
    shell::launch(&Launch {
        verb: Some("runas"),
        arguments: &arguments,
        ..Launch::new(&program.to_string_lossy())
    })
}

/// Quotes one argument such that `CommandLineToArgvW` and the C runtime get it back unchanged.
fn quote(argument: &str) -> String {
    let mut quoted = String::with_capacity(argument.len() + 2);
    quoted.push('"');
    let mut backslashes = 0;
    for character in argument.chars() {
        match character {
            '\\' => backslashes += 1,
            // Backslashes are only special in front of a quotation mark.
            '"' => {
                quoted.extend(std::iter::repeat_n('\\', backslashes + 1));
                backslashes = 0;
            }
            _ => backslashes = 0,
        }
        quoted.push(character);
    }
    quoted.extend(std::iter::repeat_n('\\', backslashes));
    quoted.push('"');
    quoted
}

/// Whether the user wants animations at all.
pub fn animations_enabled() -> bool {
    let mut enabled = BOOL::from(true);
    // SAFETY: This action writes one BOOL.
    let _ = unsafe {
        SystemParametersInfoW(
            SPI_GETCLIENTAREAANIMATION,
            0,
            Some((&raw mut enabled).cast()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
    };
    enabled.as_bool()
}

/// Seconds since the Unix epoch.
pub fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs() as i64)
}

/// Has the taskbar pin the file that the user keeps, not what it unpacked, which the next version
/// replaces.
pub fn set_window_program(hwnd: isize) {
    let Some(program) = portable() else {
        return;
    };
    let program = program.to_string_lossy();
    let set = || -> Result<()> {
        // SAFETY: Windows validates the window handle.
        let store: IPropertyStore = unsafe { SHGetPropertyStoreForWindow(HWND(hwnd as *mut _)) }?;
        for (key, text) in [
            (PKEY_AppUserModel_RelaunchCommand, quote(&program)),
            (
                PKEY_AppUserModel_RelaunchDisplayNameResource,
                "SpaceViewer".into(),
            ),
            (
                PKEY_AppUserModel_RelaunchIconResource,
                format!("{program},-1"),
            ),
            // The others only count once there is an id.
            (PKEY_AppUserModel_ID, "SpaceViewer.Portable".into()),
        ] {
            let text = HSTRING::from(text);
            let value = PROPVARIANT {
                Anonymous: PROPVARIANT_0 {
                    Anonymous: ManuallyDrop::new(PROPVARIANT_0_0 {
                        vt: VT_LPWSTR,
                        Anonymous: PROPVARIANT_0_0_0 {
                            pwszVal: PWSTR(text.as_ptr().cast_mut()),
                        },
                        ..Default::default()
                    }),
                },
            };
            // SAFETY: The store copies the text, which outlives the call and is not changed.
            unsafe { store.SetValue(&key, &value) }?;
        }
        // SAFETY: No arguments.
        unsafe { store.Commit() }
    };
    // Without this, everything works except for pinning.
    let _ = set();
}

/// Gives a window the icon of this program, if it has one.
pub fn set_window_icon(hwnd: isize) {
    /// Resource id of the icon in the executable, in the form of a string pointer.
    const ICON: PCWSTR = PCWSTR(std::ptr::without_provenance(1));
    let window = HWND(hwnd as *mut _);
    for (kind, metric) in [(ICON_SMALL, SM_CXSMICON), (ICON_BIG, SM_CXICON)] {
        // SAFETY: Windows validates the window handle, and the icon stays loaded until the
        // process ends, as the window keeps using it.
        unsafe {
            let size = GetSystemMetricsForDpi(metric, GetDpiForWindow(window));
            let Ok(module) = GetModuleHandleW(None) else {
                return;
            };
            if let Ok(icon) = LoadImageW(
                Some(module.into()),
                ICON,
                IMAGE_ICON,
                size,
                size,
                LR_DEFAULTCOLOR,
            ) {
                SendMessageW(
                    window,
                    WM_SETICON,
                    Some(WPARAM(kind as usize)),
                    Some(LPARAM(icon.0 as isize)),
                );
            }
        }
    }
}

/// Reports a failure that leaves the program without a window of its own.
pub fn fatal(message: &str) {
    // SAFETY: Both strings outlive the call.
    unsafe {
        MessageBoxW(
            None,
            &HSTRING::from(message),
            w!("SpaceViewer"),
            MB_ICONERROR,
        )
    };
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::UI::Shell::CommandLineToArgvW;

    fn parse(line: &str) -> Vec<String> {
        let mut count = 0;
        // SAFETY: The result holds `count` valid strings; leaking it is fine in a test.
        unsafe {
            let arguments = CommandLineToArgvW(&HSTRING::from(line), &mut count);
            (0..count as usize)
                .map(|index| (*arguments.add(index)).to_string().unwrap())
                .collect()
        }
    }

    #[test]
    fn quoted_arguments_survive() {
        assert_eq!(quote(r"C:\"), r#""C:\\""#);
        for argument in [
            "",
            r"C:\",
            r"C:\Program Files\",
            r"\\server\a share\",
            r#"a"b\"c\\"#,
            "tab\tüñ 文",
        ] {
            let line = format!("app.exe {}", quote(argument));
            assert_eq!(parse(&line), ["app.exe", argument]);
        }
    }

    #[test]
    fn answers_about_the_system() {
        assert!(now() > 1_700_000_000);
        animations_enabled();
        set_window_icon(0);
        if is_elevated() {
            enable_backup_privilege().unwrap();
        }
    }
}
