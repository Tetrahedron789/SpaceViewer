//! Questions about, and actions on, this process and its windows.

use super::shell::{self, Launch};
use std::time::{SystemTime, UNIX_EPOCH};
use windows::Win32::Foundation::{CloseHandle, HANDLE, HWND, LPARAM, WPARAM};
use windows::Win32::Security::{
    AdjustTokenPrivileges, GetTokenInformation, LUID_AND_ATTRIBUTES, LookupPrivilegeValueW,
    SE_BACKUP_NAME, SE_PRIVILEGE_ENABLED, TOKEN_ACCESS_MASK, TOKEN_ADJUST_PRIVILEGES,
    TOKEN_ELEVATION, TOKEN_PRIVILEGES, TOKEN_QUERY, TokenElevation,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::{CreateMutexW, GetCurrentProcess, OpenProcessToken};
use windows::Win32::UI::HiDpi::{GetDpiForWindow, GetSystemMetricsForDpi};
use windows::Win32::UI::WindowsAndMessaging::{
    ICON_BIG, ICON_SMALL, IMAGE_ICON, LR_DEFAULTCOLOR, LoadImageW, MB_ICONERROR, MessageBoxW,
    SM_CXICON, SM_CXSMICON, SPI_GETCLIENTAREAANIMATION, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS,
    SendMessageW, SystemParametersInfoW, WM_SETICON,
};
use windows::core::{BOOL, HSTRING, Owned, PCWSTR, Result, w};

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
    let program = std::env::current_exe().map_err(|error| super::describe_io(&error))?;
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
