//! Puts the application where Windows can load it from.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Error, ErrorKind, Write};
use std::path::Path;
use windows::Win32::Storage::Compression::*;

/// The application as `pack.rs` packs it.
pub struct Payload<'a> {
    files: Vec<(&'a str, u64)>,
    compressed: &'a [u8],
}

impl<'a> Payload<'a> {
    pub fn read(mut data: &'a [u8]) -> Option<Self> {
        let count = u32::from_le_bytes(*data.split_off(..4)?.first_chunk()?);
        let files = (0..count)
            .map(|_| {
                let length = u32::from_le_bytes(*data.split_off(..4)?.first_chunk()?);
                let name = str::from_utf8(data.split_off(..length as usize)?).ok()?;
                let size = u64::from_le_bytes(*data.split_off(..8)?.first_chunk()?);
                Some((name, size))
            })
            .collect::<Option<_>>()?;
        Some(Self {
            files,
            compressed: data,
        })
    }

    /// Bytes that the files take.
    pub fn size(&self) -> u64 {
        self.files.iter().map(|(_, size)| size).sum()
    }

    /// Whether all files are in the folder. Something that cleans up may have taken some.
    pub fn is_in(&self, folder: &Path) -> bool {
        self.files
            .iter()
            .all(|(name, size)| is_file(&folder.join(name), *size))
    }

    /// Writes the files that are missing. Others may do the same at the same time, and an
    /// interrupted attempt can be continued.
    pub fn unpack(&self, folder: &Path) -> io::Result<()> {
        let is_new = !folder.exists();
        let result = self.write(folder);
        if result.is_err() && is_new {
            // The space may be needed badly.
            let _ = fs::remove_dir_all(folder);
        }
        result
    }

    fn write(&self, folder: &Path) -> io::Result<()> {
        let contents = decompress(self.compressed, self.size() as usize)?;
        let mut contents = contents.as_slice();
        for (name, size) in &self.files {
            let data = contents
                .split_off(..*size as usize)
                .ok_or(ErrorKind::UnexpectedEof)?;
            let path = folder.join(name);
            if is_file(&path, *size) {
                continue;
            }
            fs::create_dir_all(path.parent().unwrap_or(folder))?;
            let mut temporary = path.clone().into_os_string();
            temporary.push(format!(".{}.tmp", std::process::id()));
            // A file under its real name is complete, even after a power failure.
            let written = File::create(&temporary)
                .and_then(|mut file| {
                    file.write_all(data)?;
                    file.sync_all()
                })
                .and_then(|()| fs::rename(&temporary, &path));
            if let Err(error) = written {
                let _ = fs::remove_file(&temporary);
                if !is_file(&path, *size) {
                    return Err(error);
                }
            }
        }
        Ok(())
    }
}

fn is_file(path: &Path, size: u64) -> bool {
    fs::metadata(path).is_ok_and(|data| data.is_file() && data.len() == size)
}

fn decompress(data: &[u8], size: usize) -> io::Result<Vec<u8>> {
    let mut contents = vec![0_u8; size];
    let mut written = 0;
    let mut handle = DECOMPRESSOR_HANDLE::default();
    // SAFETY: All buffers have the sizes given and outlive the calls. The handle is closed once.
    unsafe {
        CreateDecompressor(COMPRESS_ALGORITHM_LZMS, None, &mut handle)?;
        let result = Decompress(
            handle,
            Some(data.as_ptr().cast()),
            data.len(),
            Some(contents.as_mut_ptr().cast()),
            contents.len(),
            Some(&mut written),
        );
        CloseDecompressor(handle)?;
        result?;
    }
    if written != size {
        return Err(Error::from(ErrorKind::UnexpectedEof));
    }
    Ok(contents)
}

/// Removes other versions from the folder that holds one folder for each, unless they run.
pub fn remove_others(root: &Path, keep: &str, program: &str) {
    for entry in fs::read_dir(root).into_iter().flatten().flatten() {
        if entry.file_name() == keep || !entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            continue;
        }
        // Windows lets nobody write to a program that runs.
        let program = entry.path().join(program);
        let idle = match OpenOptions::new().write(true).open(&program) {
            Ok(_) => fs::remove_file(&program).is_ok(),
            Err(error) => error.kind() == ErrorKind::NotFound,
        };
        if idle {
            let _ = fs::remove_dir_all(entry.path());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pack::pack;

    #[test]
    fn packs_and_unpacks() {
        let base = std::env::temp_dir().join(format!("spaceviewer-pack-{}", std::process::id()));
        let (source, root) = (base.join("source"), base.join("root"));
        let large: Vec<u8> = (0..3_000_000_u32).map(|n| (n / 7 % 251) as u8).collect();
        let files: [(&str, &[u8]); 4] = [
            ("App.exe", &large),
            ("empty", b""),
            (r"de-DE\text.mui", "Ünï".as_bytes()),
            (r"a\b\c", b"deep"),
        ];
        for (name, data) in files {
            let path = source.join(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, data).unwrap();
        }
        let (data, id) = pack(&source).unwrap();
        assert!(data.len() < large.len() / 10);
        assert_eq!(pack(&source).unwrap().1, id);
        let payload = Payload::read(&data).unwrap();
        assert_eq!(payload.size() as usize, large.len() + 5 + 4);

        let folder = root.join("2");
        assert!(!payload.is_in(&folder));
        payload.unpack(&folder).unwrap();
        // What is missing or incomplete is put back.
        fs::remove_file(folder.join(r"a\b\c")).unwrap();
        fs::write(folder.join("App.exe"), "half").unwrap();
        assert!(!payload.is_in(&folder));
        payload.unpack(&folder).unwrap();
        assert!(payload.is_in(&folder));
        for (name, data) in files {
            assert_eq!(fs::read(folder.join(name)).unwrap(), data, "{name}");
        }
        assert_eq!(fs::read_dir(&folder).unwrap().count(), 4);

        // A folder that did not exist before is not left half full.
        let broken = Payload::read(&data[..data.len() - 100]).unwrap();
        assert!(broken.unpack(&root.join("3")).is_err());
        assert!(!root.join("3").exists());

        // An older version goes, unless it runs.
        for name in ["0", "1"] {
            payload.unpack(&root.join(name)).unwrap();
        }
        let system = std::env::var("SystemRoot").unwrap();
        let running = root.join("1").join("App.exe");
        fs::copy(format!(r"{system}\System32\ping.exe"), &running).unwrap();
        let mut process = std::process::Command::new(&running)
            .args(["-n", "60", "127.0.0.1"])
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        remove_others(&root, "2", "App.exe");
        let still_there = root.join("1").join(r"a\b\c").exists() && running.exists();
        process.kill().unwrap();
        process.wait().unwrap();
        assert!(still_there);
        assert!(!root.join("0").exists());
        assert!(payload.is_in(&folder));
        fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn rejects_nonsense() {
        assert!(Payload::read(&[]).is_none());
        assert!(Payload::read(&[1, 0, 0, 0, 9, 0, 0, 0, b'a']).is_none());
    }
}
