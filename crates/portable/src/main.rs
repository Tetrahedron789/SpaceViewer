//! SpaceViewer as a single file.
//!
//! WinUI only works from files on disk. So this program holds the whole application, puts it into
//! the user's application data on the first start, and starts it from there.

#![cfg_attr(not(test), windows_subsystem = "windows")]

#[cfg(all(windows, test))]
mod pack;
#[cfg(windows)]
mod unpack;

#[cfg(windows)]
fn main() {
    if let Err(message) = launch::run() {
        launch::report(&message);
        std::process::exit(1);
    }
}

#[cfg(windows)]
mod launch {
    use super::unpack::{Payload, remove_others};
    use std::path::{Path, PathBuf};
    use std::process::Command;
    use windows::Win32::System::Com::{
        CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
    };
    use windows::Win32::UI::Shell::{
        CLSID_ProgressDialog, IProgressDialog, PROGDLG_MARQUEEPROGRESS, PROGDLG_NOCANCEL,
        PROGDLG_NOTIME,
    };
    use windows::Win32::UI::WindowsAndMessaging::{MB_ICONERROR, MessageBoxW};
    use windows::core::{HSTRING, w};

    static PAYLOAD: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/payload"));
    const NAME: &str = concat!(env!("CARGO_PKG_VERSION"), "-", env!("PAYLOAD_ID"));
    const PROGRAM: &str = "SpaceViewer.exe";

    pub fn run() -> Result<(), String> {
        let payload = Payload::read(PAYLOAD).ok_or("This file does not contain SpaceViewer.")?;
        let own = std::env::current_exe().map_err(|error| error.to_string())?;
        let roots = roots(&own);
        let mut root = roots.iter().find(|root| payload.is_in(&root.join(NAME)));
        if root.is_none() {
            let _dialog = Dialog::show();
            let mut problems = String::new();
            root = roots.iter().find(|root| {
                let result = payload.unpack(&root.join(NAME));
                if let Err(error) = &result {
                    problems += &format!("\n\n{}\n{error}", root.display());
                }
                result.is_ok()
            });
            if root.is_none() {
                let size = payload.size().div_ceil(1 << 20);
                return Err(format!(
                    "SpaceViewer needs {size} MB to unpack itself in one of these folders:{problems}"
                ));
            }
        }
        let root = root.expect("found or unpacked");
        Command::new(root.join(NAME).join(PROGRAM))
            .args(std::env::args_os().skip(1))
            // What to start instead of the unpacked program, and to replace by an update.
            .env("SPACEVIEWER_PORTABLE", &own)
            .spawn()
            .map_err(|error| format!("SpaceViewer could not start.\n\n{error}"))?;
        for root in &roots {
            remove_others(root, NAME, PROGRAM);
        }
        Ok(())
    }

    /// Where to unpack to. A drive that is full is a good reason to start this program, so there
    /// is a second choice, which can be on another drive.
    fn roots(own: &Path) -> Vec<PathBuf> {
        let variable = |name| std::env::var_os(name).filter(|value| !value.is_empty());
        let data = variable("SPACEVIEWER_DATA")
            .map(PathBuf::from)
            .or_else(|| Some(PathBuf::from(variable("LOCALAPPDATA")?).join("SpaceViewer")));
        data.map(|data| data.join("portable"))
            .into_iter()
            .chain(own.parent().map(|folder| folder.join("SpaceViewer files")))
            .collect()
    }

    pub fn report(message: &str) {
        // SAFETY: The strings outlive the call.
        unsafe {
            MessageBoxW(
                None,
                &HSTRING::from(message),
                w!("SpaceViewer"),
                MB_ICONERROR,
            )
        };
    }

    /// Tells the user why the first start takes a moment.
    struct Dialog(Option<IProgressDialog>);

    impl Dialog {
        fn show() -> Self {
            // SAFETY: COM stays initialised until the process ends, and all strings are constants.
            let dialog = unsafe {
                CoInitializeEx(None, COINIT_APARTMENTTHREADED)
                    .ok()
                    .and_then(|()| {
                        let dialog: IProgressDialog =
                            CoCreateInstance(&CLSID_ProgressDialog, None, CLSCTX_INPROC_SERVER)?;
                        dialog.SetTitle(w!("SpaceViewer"))?;
                        dialog.SetLine(
                            1,
                            w!("Getting ready for the first start..."),
                            false,
                            None,
                        )?;
                        dialog.StartProgressDialog(
                            None,
                            None,
                            PROGDLG_MARQUEEPROGRESS | PROGDLG_NOCANCEL | PROGDLG_NOTIME,
                            None,
                        )?;
                        Ok(dialog)
                    })
            };
            Self(dialog.ok())
        }
    }

    impl Drop for Dialog {
        fn drop(&mut self) {
            if let Some(dialog) = &self.0 {
                // SAFETY: The dialog was started.
                let _ = unsafe { dialog.StopProgressDialog() };
            }
        }
    }
}

#[cfg(not(windows))]
fn main() {
    eprintln!("SpaceViewer runs on Windows only.");
    std::process::exit(1);
}
