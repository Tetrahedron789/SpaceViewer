//! Everything that talks to Windows directly, apart from the user interface.

pub mod drives;
mod http;
pub mod process;
pub mod scan;
pub mod shell;
pub mod store;
pub mod update;

use std::io;
use windows::Win32::Foundation::WIN32_ERROR;
use windows::Win32::System::Diagnostics::Debug::{
    SEM_FAILCRITICALERRORS, SEM_NOOPENFILEERRORBOX, SetThreadErrorMode,
};
use windows::core::HRESULT;

/// Prefixes an absolute path so that Windows neither limits its length nor reinterprets it.
fn verbatim(path: &str) -> String {
    if path.starts_with(r"\\?\") || path.starts_with(r"\\.\") {
        return path.to_owned();
    }
    let path = path.replace('/', r"\");
    match path.strip_prefix(r"\\") {
        Some(share) => format!(r"\\?\UNC\{share}"),
        None => format!(r"\\?\{path}"),
    }
}

/// Undoes [`verbatim`], except for paths that cannot be written any other way.
fn plain(path: &str) -> String {
    if let Some(share) = path.strip_prefix(r"\\?\UNC\") {
        return format!(r"\\{share}");
    }
    match path.strip_prefix(r"\\?\") {
        Some(rest) if rest.as_bytes().get(1) == Some(&b':') => rest.to_owned(),
        _ => path.to_owned(),
    }
}

/// Stops Windows from showing "There is no disk in the drive" on behalf of this thread.
fn suppress_error_dialogs() {
    // SAFETY: Only changes a flag of the calling thread.
    let _ = unsafe { SetThreadErrorMode(SEM_FAILCRITICALERRORS | SEM_NOOPENFILEERRORBOX, None) };
}

/// The sentence Windows has for this code, such as "Access is denied."
fn describe(code: HRESULT) -> String {
    let message = code.message();
    let message = message.trim();
    if message.is_empty() {
        format!("Windows reported error 0x{:08X}.", code.0)
    } else {
        message.to_owned()
    }
}

/// Like [`describe`]; unlike the text of [`io::Error`], without a trailing error number.
fn describe_io(error: &io::Error) -> String {
    match error.raw_os_error() {
        Some(code) => describe(WIN32_ERROR(code as u32).to_hresult()),
        None => error.to_string(),
    }
}

/// UTF-16 text up to the first NUL.
fn from_wide(text: &[u16]) -> String {
    let end = text.iter().position(|&unit| unit == 0);
    String::from_utf16_lossy(&text[..end.unwrap_or(text.len())])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verbatim_paths_round_trip() {
        for (path, expected) in [
            (r"C:\", r"\\?\C:\"),
            (r"C:\a.\b ", r"\\?\C:\a.\b "),
            (r"\\server\share\x", r"\\?\UNC\server\share\x"),
        ] {
            assert_eq!(verbatim(path), expected);
            assert_eq!(verbatim(expected), expected);
            assert_eq!(plain(expected), path);
            assert_eq!(plain(path), path);
        }
        assert_eq!(verbatim("C:/a/b"), r"\\?\C:\a\b");
        let volume = r"\\?\Volume{4c1b02c1-d990-11dc-99ae-806e6f6e6963}\";
        assert_eq!(plain(volume), volume);
    }

    #[test]
    fn errors_are_plain_sentences() {
        assert!(!describe_io(&io::Error::from_raw_os_error(5)).contains("os error"));
        assert_eq!(describe_io(&io::Error::other("Custom.")), "Custom.");
        assert!(!describe(HRESULT(0x8027_0099_u32 as i32)).is_empty());
    }
}
