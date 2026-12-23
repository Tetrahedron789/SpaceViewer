//! Finds, downloads and installs new versions of this program.

use super::shell::{self, Launch};
use super::{describe_io, http, process, store};
use spaceviewer_core::update::{Version, digest_of, release_of};
use std::fs::{File, OpenOptions};
use std::io::{self, Read};
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::AsRawHandle;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use windows::Win32::Foundation::HANDLE;
use windows::Win32::Security::Cryptography::{BCRYPT_SHA256_ALG_HANDLE, BCryptHash};
use windows::Win32::Storage::FileSystem::{
    FILE_SHARE_READ, GetFinalPathNameByHandleW, VOLUME_NAME_DOS,
};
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
    /// How to install it. Missing for a copy that is neither installed nor the portable file.
    pub setup: Option<Setup>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Setup {
    file: String,
    address: String,
    digest: [u8; 32],
    kind: Kind,
}

impl Setup {
    /// Whether Windows will ask for the approval of an administrator.
    pub fn needs_approval(&self) -> bool {
        self.kind == Kind::InstalledForEveryone && !process::is_elevated()
    }
}

/// Where this copy came from.
#[derive(Clone, Debug, PartialEq)]
enum Kind {
    InstalledForUser,
    InstalledForEveryone,
    /// A single file at this place.
    Portable(PathBuf),
}

/// The newest version, unless this one is as new.
pub fn check() -> Result<Option<Release>, String> {
    // A test can pretend to be an older version, but never a newer one.
    let actual = Version::parse(env!("CARGO_PKG_VERSION"));
    let pretended = std::env::var("SPACEVIEWER_PRETEND_VERSION")
        .ok()
        .and_then(|text| Version::parse(&text));
    let current = pretended
        .filter(|version| Some(*version) < actual)
        .or(actual);
    let portable = process::portable().map(|file| Kind::Portable(file.to_owned()));
    check_at(LATEST, current, portable.or_else(installed))
}

fn check_at(
    latest: &str,
    current: Option<Version>,
    kind: Option<Kind>,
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
    let package = match kind {
        Some(Kind::Portable(_)) => "portable",
        _ => "setup",
    };
    let file = format!("SpaceViewer-{version}-{arch}-{package}.exe");
    let digest = match sums.status {
        200 => digest_of(&String::from_utf8_lossy(&sums.body), &file),
        404 => None,
        status => return Err(format!("The server answered with status {status}.")),
    };
    // The files follow a few minutes after the release.
    let digest = digest.ok_or_else(|| {
        format!("Version {version} is being published. Try again in a few minutes.")
    })?;
    Ok(Some(Release {
        version,
        setup: kind.map(|kind| Setup {
            address: format!("{files}/{file}"),
            file,
            digest,
            kind,
        }),
        page: address,
    }))
}

/// For whom the setup program installed this very copy, if it did.
fn installed() -> Option<Kind> {
    let program = std::env::current_exe().ok()?;
    let own = std::fs::canonicalize(program.parent()?).ok()?;
    [
        (HKEY_CURRENT_USER, Kind::InstalledForUser),
        (HKEY_LOCAL_MACHINE, Kind::InstalledForEveryone),
    ]
    .into_iter()
    .find_map(|(root, kind)| {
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
        (std::fs::canonicalize(folder).ok()? == own).then_some(kind)
    })
}

/// What to start to complete an update, which nobody can change any more.
pub struct Installer {
    path: PathBuf,
    arguments: &'static str,
    /// Keeps others from writing to, renaming or deleting the file.
    _file: File,
}

/// Downloads a new version and makes sure that it is the one that was published. The portable
/// file is replaced right away.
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
    std::fs::create_dir_all(folder)
        .and_then(|()| std::fs::write(&path, &response.body))
        .map_err(|error| describe_io(&error))?;
    let checked = lock(&path, &setup.digest);
    if checked.is_err() {
        let _ = std::fs::remove_file(&path);
    }
    let (path, file) = match (checked?, &setup.kind) {
        ((path, _file), Kind::Portable(program)) => {
            replace(program, &path).map_err(|error| describe_io(&error))?;
            lock(program, &setup.digest)?
        }
        (checked, _) => checked,
    };
    Ok(Installer {
        path,
        arguments: match setup.kind {
            Kind::InstalledForUser => "/SILENT /NORESTART /CURRENTUSER /RELAUNCH=1",
            Kind::InstalledForEveryone => "/SILENT /NORESTART /ALLUSERS /RELAUNCH=1",
            Kind::Portable(_) => "",
        },
        _file: file,
    })
}

/// Opens a file such that it cannot change until it is closed, and makes sure that it is the
/// expected one from then on.
///
/// Also returns where it really is. That path leads to the same file until then, while a link on
/// the way there could be changed to lead to another.
fn lock(path: &Path, digest: &[u8; 32]) -> Result<(PathBuf, File), String> {
    let open = || -> io::Result<(File, Vec<u8>)> {
        let mut file = OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ.0)
            .open(path)?;
        let mut contents = Vec::new();
        file.read_to_end(&mut contents)?;
        Ok((file, contents))
    };
    let (file, contents) = open().map_err(|error| describe_io(&error))?;
    if sha256(&contents).as_ref() != Some(digest) {
        return Err("The download is damaged. Please try again.".into());
    }
    let mut real = vec![0; 1 << 15];
    // SAFETY: The handle is open, and the buffer is passed with its length.
    let length = unsafe {
        GetFinalPathNameByHandleW(HANDLE(file.as_raw_handle()), &mut real, VOLUME_NAME_DOS)
    };
    let real = if (1..real.len()).contains(&(length as usize)) {
        super::plain(&super::from_wide(&real)).into()
    } else if process::is_elevated() {
        return Err(describe_io(&io::Error::last_os_error()));
    } else {
        // Some virtual drives have no such path. Without special rights, nothing is at stake.
        path.to_owned()
    };
    Ok((real, file))
}

/// Puts a copy of `new` in the place of `program`, which is one or the other at any time.
fn replace(program: &Path, new: &Path) -> io::Result<()> {
    let mut temporary = program.as_os_str().to_owned();
    temporary.push(".new");
    let result = std::fs::copy(new, &temporary)
        .and_then(|_| File::options().write(true).open(&temporary)?.sync_all())
        .and_then(|()| std::fs::rename(&temporary, program));
    if result.is_err() {
        let _ = std::fs::remove_file(&temporary);
    }
    result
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

/// Starts the pending update. It opens the new version when done.
pub fn install_pending() -> Result<(), String> {
    let pending = PENDING
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .take();
    let Some(installer) = pending else {
        return Ok(());
    };
    shell::launch(&Launch {
        arguments: installer.arguments,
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
    fn serve(pages: Vec<(String, u32, String)>) -> String {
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

    fn real(path: &Path) -> PathBuf {
        let path = std::fs::canonicalize(path).unwrap();
        super::super::plain(path.to_str().unwrap()).into()
    }

    fn hex(bytes: &[u8]) -> String {
        bytes.iter().map(|byte| format!("{byte:02x}")).collect()
    }

    fn release(contents: &str, digest: &str) -> String {
        let files = ["setup", "portable"]
            .map(|package| format!("SpaceViewer-1.2.0-{}-{package}.exe", arch()));
        let sums: String = files
            .iter()
            .map(|file| format!("{digest}  {file}\n"))
            .collect();
        let mut pages = vec![
            // The repository has another name by now.
            (
                "/old/releases/latest".into(),
                302,
                "{base}/new/releases/latest".into(),
            ),
            (
                "/new/releases/latest".into(),
                302,
                "{base}/new/releases/tag/v1.2.0".into(),
            ),
            (
                "/new/releases/download/v1.2.0/SHA256SUMS.txt".into(),
                302,
                "{base}/sums".into(),
            ),
            ("/sums".into(), 200, sums),
        ];
        pages.extend(files.map(|file| {
            let path = format!("/new/releases/download/v1.2.0/{file}");
            (path, 200, contents.to_owned())
        }));
        serve(pages)
    }

    #[test]
    fn replaces_the_portable_file() {
        let base = release("new", &hex(&sha256(b"new").unwrap()));
        let latest = format!("{base}/new/releases/latest");
        let folder =
            std::env::temp_dir().join(format!("spaceviewer-replace-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let program = folder.join("My SpaceViewer.exe");
        std::fs::write(&program, "old").unwrap();
        let kind = Some(Kind::Portable(program.clone()));
        let found = check_at(&latest, Version::parse("1.1.0"), kind)
            .unwrap()
            .unwrap();
        let installer = download_to(&folder.join("updates"), &found.setup.unwrap()).unwrap();
        assert_eq!(installer.path, real(&program));
        assert_eq!(std::fs::read(&program).unwrap(), b"new");
        assert!(std::fs::write(&program, "other").is_err());
        drop(installer);
        assert_eq!(std::fs::read_dir(&folder).unwrap().count(), 2);
        // Something that cannot be replaced stays as it is.
        let locked = lock(&program, &sha256(b"new").unwrap()).unwrap();
        assert!(replace(&program, &folder.join("missing")).is_err());
        assert!(replace(&program, &program).is_err());
        drop(locked);
        assert!(lock(&program, &[0; 32]).is_err());
        assert_eq!(std::fs::read(&program).unwrap(), b"new");
        assert_eq!(std::fs::read_dir(&folder).unwrap().count(), 2);
        std::fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn finds_and_downloads_a_new_version() {
        let digest = hex(&sha256(b"setup").unwrap());
        let base = release("setup", &digest);
        let latest = format!("{base}/old/releases/latest");
        let current = Version::parse("1.1.9");
        let found = check_at(&latest, current, Some(Kind::InstalledForUser))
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
        let found = check_at(
            &latest,
            Version::parse("1.0.0"),
            Some(Kind::InstalledForUser),
        );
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
        let to = |path: &str, status, text: &str| (path.to_owned(), status, text.to_owned());
        let base = serve(vec![
            to(
                "/unfinished/releases/latest",
                302,
                "{base}/unfinished/releases/tag/v2.0.0",
            ),
            to(
                "/filtered/releases/latest",
                302,
                "{base}/filtered/releases/tag/v2.0.0",
            ),
            to(
                "/filtered/releases/download/v2.0.0/SHA256SUMS.txt",
                403,
                "Blocked",
            ),
            to("/empty/releases/latest", 302, "{base}/empty/releases"),
            to("/empty/releases", 200, "Nothing here"),
            to(
                "/preview/releases/latest",
                302,
                "{base}/preview/releases/tag/v2.0.0-rc1",
            ),
            to(
                "/elsewhere/releases/latest",
                302,
                "http://example.com/releases/tag/v2.0.0",
            ),
        ]);
        let check = |name| check_at(&format!("{base}/{name}/releases/latest"), current, None);
        assert_eq!(check("empty"), Ok(None));
        assert_eq!(check("preview"), Ok(None));
        let problem = |name| check(name).unwrap_err();
        assert!(problem("unfinished").contains("Version 2.0.0 is being published"));
        assert!(problem("filtered").contains("403"));
        assert!(problem("elsewhere").contains("302"));
        assert!(problem("missing").contains("404"));
        assert!(check_at("http://127.0.0.1:1/x", current, None).is_err());
    }
}
