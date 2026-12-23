//! Finds, downloads and installs new versions of this program.

use super::shell::{self, Launch};
use super::{describe_io, http, store};
use spaceviewer_core::update::{Version, digest_of, release_of};
use std::fs::{File, OpenOptions};
use std::io::{self, Read};
use std::os::windows::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use windows::Win32::Security::Cryptography::{BCRYPT_SHA256_ALG_HANDLE, BCryptHash};
use windows::Win32::Storage::FileSystem::FILE_SHARE_READ;
use windows::Win32::System::Registry::{
    HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ, RegGetValueW,
};
use windows::core::w;

const LATEST: &str = concat!(env!("CARGO_PKG_REPOSITORY"), "/releases/latest");
const LARGEST_SETUP: usize = 200 << 20;
const FOLDER: &str = "updates";

/// A version newer than this one.
#[derive(Clone, Debug, PartialEq)]
pub struct Release {
    pub version: Version,
    /// The address of the page that describes it.
    pub page: String,
    /// How to install it. Missing for a copy that was not installed by the setup program.
    pub setup: Option<Setup>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Setup {
    file: String,
    address: String,
    digest: [u8; 32],
    scope: Scope,
}

/// For whom this copy was installed.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Scope {
    User,
    Everyone,
}

/// The newest version, unless this one is as new or its files are not all published yet.
pub fn check() -> Result<Option<Release>, String> {
    // A test can pretend to be an older version, but never a newer one.
    let actual = Version::parse(env!("CARGO_PKG_VERSION"));
    let pretended = std::env::var("SPACEVIEWER_PRETEND_VERSION")
        .ok()
        .and_then(|text| Version::parse(&text));
    let current = pretended
        .filter(|version| Some(*version) < actual)
        .or(actual);
    check_at(LATEST, current, scope())
}

fn check_at(
    latest: &str,
    current: Option<Version>,
    scope: Option<Scope>,
) -> Result<Option<Release>, String> {
    let mut address = latest.to_owned();
    // The address of the newest release leads to the one with its version. A renamed
    // repository adds a step.
    for _ in 0..5 {
        let response = http::get(&address, false, 1 << 20)?;
        match response.location {
            Some(next) if http::origin(&next) == http::origin(latest) => address = next,
            // There is no release.
            _ if response.status == 200 => return Ok(None),
            _ => {
                return Err(format!(
                    "The server answered with status {}.",
                    response.status
                ));
            }
        }
        if address.contains("/releases/tag/") {
            break;
        }
    }
    let Some((repository, version)) = release_of(&address) else {
        return Ok(None);
    };
    if Some(version) <= current {
        return Ok(None);
    }
    let files = format!("{repository}/releases/download/v{version}");
    let sums = http::get(&format!("{files}/SHA256SUMS.txt"), true, 1 << 16)?;
    let arch = if cfg!(target_arch = "aarch64") {
        "arm64"
    } else {
        "x64"
    };
    let file = format!("SpaceViewer-{version}-{arch}-setup.exe");
    // The files follow a few minutes after the release.
    let Some(digest) = Some(sums)
        .filter(|sums| sums.status == 200)
        .and_then(|sums| digest_of(&String::from_utf8_lossy(&sums.body), &file))
    else {
        return Ok(None);
    };
    Ok(Some(Release {
        version,
        setup: scope.map(|scope| Setup {
            address: format!("{files}/{file}"),
            file,
            digest,
            scope,
        }),
        page: address,
    }))
}

/// For whom the setup program installed this very copy, if it did.
fn scope() -> Option<Scope> {
    let program = std::env::current_exe().ok()?;
    let own = std::fs::canonicalize(program.parent()?).ok()?;
    [
        (HKEY_CURRENT_USER, Scope::User),
        (HKEY_LOCAL_MACHINE, Scope::Everyone),
    ]
    .into_iter()
    .find_map(|(root, scope)| {
        let mut folder = [0_u16; 1024];
        let mut size = size_of_val(&folder) as u32;
        // SAFETY: The buffer has the size given, and all of it outlives the call.
        let result = unsafe {
            RegGetValueW(
                root,
                // `AppId` in `installer.iss`.
                w!(
                    r"Software\Microsoft\Windows\CurrentVersion\Uninstall\{6F0C7C1E-3B0B-4F0B-9B57-2C7E5D8A4E11}_is1"
                ),
                w!("InstallLocation"),
                RRF_RT_REG_SZ,
                None,
                Some(folder.as_mut_ptr().cast()),
                Some(&mut size),
            )
        };
        let folder = result.is_ok().then(|| super::from_wide(&folder))?;
        (std::fs::canonicalize(folder).ok()? == own).then_some(scope)
    })
}

/// A setup program that nobody can change any more.
pub struct Installer {
    path: PathBuf,
    scope: Scope,
    /// Keeps others from writing to, renaming or deleting the file.
    _file: File,
}

/// Downloads a setup program and makes sure that it is the one that was published.
pub fn download(setup: &Setup) -> Result<Installer, String> {
    let folder = folder().map_err(|error| describe_io(&error))?;
    let folder = folder.join(std::process::id().to_string());
    download_to(&folder, setup)
}

fn download_to(folder: &Path, setup: &Setup) -> Result<Installer, String> {
    let response = http::get(&setup.address, true, LARGEST_SETUP)?;
    if response.status != 200 {
        return Err(format!(
            "The server answered with status {}.",
            response.status
        ));
    }
    let path = folder.join(&setup.file);
    let store = || -> io::Result<(File, Vec<u8>)> {
        std::fs::create_dir_all(folder)?;
        std::fs::write(&path, &response.body)?;
        // What counts is what is in the file from the moment that it can no longer change.
        let mut file = OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ.0)
            .open(&path)?;
        let mut contents = Vec::new();
        file.read_to_end(&mut contents)?;
        Ok((file, contents))
    };
    let (file, contents) = store().map_err(|error| describe_io(&error))?;
    if sha256(&contents) != Some(setup.digest) {
        drop(file);
        let _ = std::fs::remove_file(&path);
        return Err("The download is damaged. Please try again.".into());
    }
    Ok(Installer {
        path,
        scope: setup.scope,
        _file: file,
    })
}

fn sha256(data: &[u8]) -> Option<[u8; 32]> {
    let mut digest = [0; 32];
    // SAFETY: The algorithm is a constant, and both buffers outlive the call.
    unsafe { BCryptHash(BCRYPT_SHA256_ALG_HANDLE, None, data, &mut digest) }
        .is_ok()
        .then_some(digest)
}

fn folder() -> io::Result<PathBuf> {
    Ok(store::folder()?.join(FOLDER))
}

/// Removes what earlier updates left behind, as far as it is no longer in use.
pub fn clean() {
    if let Ok(folder) = folder()
        && folder.exists()
    {
        let _ = std::fs::remove_dir_all(folder);
    }
}

/// The update to install once this program has closed its window.
static PENDING: Mutex<Option<Installer>> = Mutex::new(None);

pub fn install_at_exit(installer: Installer) {
    *PENDING.lock().unwrap_or_else(PoisonError::into_inner) = Some(installer);
}

/// Starts the pending setup, which waits for nothing but the end of this process, and opens the
/// new version when done.
pub fn install_pending() -> Result<(), String> {
    let pending = PENDING
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .take();
    let Some(installer) = pending else {
        return Ok(());
    };
    let scope = match installer.scope {
        Scope::User => "/CURRENTUSER",
        Scope::Everyone => "/ALLUSERS",
    };
    shell::launch(&Launch {
        arguments: &format!("/SILENT /NORESTART {scope} /RELAUNCH=1"),
        ..Launch::new(&installer.path.to_string_lossy())
    })
    .map(drop)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;

    /// Serves these paths, each with a status and either a redirect target or a body.
    fn serve(pages: Vec<(&'static str, u32, String)>) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        let base = address.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let mut stream = stream.unwrap();
                let mut lines = BufReader::new(stream.try_clone().unwrap()).lines();
                let request = lines.next().unwrap().unwrap();
                while lines
                    .next()
                    .is_some_and(|line| line.is_ok_and(|line| !line.is_empty()))
                {}
                let path = request.split(' ').nth(1).unwrap();
                let (status, text) = pages
                    .iter()
                    .find(|page| page.0 == path)
                    .map_or((404, ""), |page| (page.1, &page.2));
                let text = text.replace("{base}", &base);
                let (header, body) = if status == 302 {
                    (format!("Location: {text}\r\n"), "")
                } else {
                    (String::new(), text.as_str())
                };
                let length = body.len();
                write!(
                    stream,
                    "HTTP/1.1 {status} X\r\n{header}Content-Length: {length}\r\nConnection: close\r\n\r\n{body}"
                )
                .unwrap();
            }
        });
        address
    }

    fn arch() -> &'static str {
        if cfg!(target_arch = "aarch64") {
            "arm64"
        } else {
            "x64"
        }
    }

    fn hex(bytes: &[u8]) -> String {
        bytes.iter().map(|byte| format!("{byte:02x}")).collect()
    }

    fn release(contents: &str, digest: &str) -> String {
        let file = format!("SpaceViewer-1.2.0-{}-setup.exe", arch());
        let setup: &'static str = if arch() == "x64" {
            "/new/releases/download/v1.2.0/SpaceViewer-1.2.0-x64-setup.exe"
        } else {
            "/new/releases/download/v1.2.0/SpaceViewer-1.2.0-arm64-setup.exe"
        };
        serve(vec![
            // The repository has another name by now.
            (
                "/old/releases/latest",
                302,
                "{base}/new/releases/latest".into(),
            ),
            (
                "/new/releases/latest",
                302,
                "{base}/new/releases/tag/v1.2.0".into(),
            ),
            (
                "/new/releases/download/v1.2.0/SHA256SUMS.txt",
                302,
                "{base}/sums".into(),
            ),
            ("/sums", 200, format!("{digest}  {file}\n")),
            (setup, 200, contents.into()),
        ])
    }

    #[test]
    fn finds_and_downloads_a_new_version() {
        let digest = hex(&sha256(b"setup").unwrap());
        let base = release("setup", &digest);
        let latest = format!("{base}/old/releases/latest");
        let current = Version::parse("1.1.9");
        let found = check_at(&latest, current, Some(Scope::User))
            .unwrap()
            .unwrap();
        assert_eq!(found.version, Version::parse("1.2.0").unwrap());
        assert_eq!(found.page, format!("{base}/new/releases/tag/v1.2.0"));

        let folder =
            std::env::temp_dir().join(format!("spaceviewer-update-{}", std::process::id()));
        let installer = download_to(&folder, &found.setup.unwrap()).unwrap();
        assert_eq!(std::fs::read(&installer.path).unwrap(), b"setup");
        // It stays what it was when it was checked.
        assert!(std::fs::write(&installer.path, "other").is_err());
        assert!(std::fs::remove_file(&installer.path).is_err());
        assert!(std::fs::rename(&folder, folder.with_extension("moved")).is_err());
        drop(installer);
        std::fs::remove_dir_all(&folder).unwrap();

        let portable = check_at(&latest, current, None).unwrap().unwrap();
        assert_eq!(portable.setup, None);
        for version in ["1.2.0", "1.10.0"] {
            assert_eq!(check_at(&latest, Version::parse(version), None), Ok(None));
        }
    }

    #[test]
    fn rejects_a_damaged_download() {
        let base = release("something else", &hex(&sha256(b"setup").unwrap()));
        let latest = format!("{base}/new/releases/latest");
        let found = check_at(&latest, Version::parse("1.0.0"), Some(Scope::User));
        let folder =
            std::env::temp_dir().join(format!("spaceviewer-damaged-{}", std::process::id()));
        let result = download_to(&folder, &found.unwrap().unwrap().setup.unwrap());
        assert!(result.is_err_and(|error| error.contains("damaged")));
        assert_eq!(std::fs::read_dir(&folder).unwrap().count(), 0);
        std::fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn copes_with_unusual_answers() {
        let current = Version::parse("1.0.0");
        let base = serve(vec![
            // No files yet, no release at all, a preview, and somebody else's server.
            (
                "/a/releases/latest",
                302,
                "{base}/a/releases/tag/v2.0.0".into(),
            ),
            ("/b/releases/latest", 302, "{base}/b/releases".into()),
            ("/b/releases", 200, "Nothing here".into()),
            (
                "/c/releases/latest",
                302,
                "{base}/c/releases/tag/v2.0.0-rc1".into(),
            ),
            (
                "/d/releases/latest",
                302,
                "http://example.com/releases/tag/v2.0.0".into(),
            ),
        ]);
        for repository in ["a", "b", "c"] {
            let latest = format!("{base}/{repository}/releases/latest");
            assert_eq!(check_at(&latest, current, None), Ok(None), "{repository}");
        }
        for repository in ["d", "e"] {
            let latest = format!("{base}/{repository}/releases/latest");
            assert!(check_at(&latest, current, None).is_err(), "{repository}");
        }
        assert!(check_at("http://127.0.0.1:1/x", current, None).is_err());
    }
}
