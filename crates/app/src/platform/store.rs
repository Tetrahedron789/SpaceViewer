//! Where the user's preferences are kept.

use spaceviewer_core::settings::Settings;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

const FILE: &str = "settings.json";

/// Missing or damaged settings read as defaults.
pub fn load() -> Settings {
    folder().map_or_else(|_| Settings::default(), |folder| load_from(&folder))
}

pub fn save(settings: &Settings) -> io::Result<()> {
    save_to(&folder()?, settings)
}

pub(super) fn folder() -> io::Result<PathBuf> {
    let variable = |name| std::env::var_os(name).filter(|value| !value.is_empty());
    variable("SPACEVIEWER_DATA")
        .map(PathBuf::from)
        .or_else(|| Some(PathBuf::from(variable("LOCALAPPDATA")?).join("SpaceViewer")))
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "There is no place for settings."))
}

fn load_from(folder: &Path) -> Settings {
    match std::fs::read(folder.join(FILE)) {
        Ok(bytes) => Settings::from_json(&String::from_utf8_lossy(&bytes)),
        Err(_) => Settings::default(),
    }
}

fn save_to(folder: &Path, settings: &Settings) -> io::Result<()> {
    std::fs::create_dir_all(folder)?;
    // Another running instance must not write to the same temporary file.
    let temporary = folder.join(format!("{FILE}.{}.tmp", std::process::id()));
    let result = write(&temporary, settings.to_json().as_bytes())
        .and_then(|()| std::fs::rename(&temporary, folder.join(FILE)));
    if result.is_err() {
        let _ = std::fs::remove_file(&temporary);
    }
    result
}

fn write(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut file = std::fs::File::create(path)?;
    file.write_all(bytes)?;
    file.sync_all()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saves_and_loads() {
        let base = std::env::temp_dir().join(format!("spaceviewer-store-{}", std::process::id()));
        let folder = base.join("nested");
        assert_eq!(load_from(&folder), Settings::default());
        let mut settings = Settings::default();
        for path in [r"C:\", r"D:\Ünï"] {
            settings.remember(path);
            save_to(&folder, &settings).unwrap();
            assert_eq!(load_from(&folder), settings);
        }
        assert_eq!(std::fs::read_dir(&folder).unwrap().count(), 1);
        std::fs::write(folder.join(FILE), [0xff, 0]).unwrap();
        assert_eq!(load_from(&folder), Settings::default());
        std::fs::remove_dir_all(base).unwrap();
    }
}
