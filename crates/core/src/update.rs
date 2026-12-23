//! Reads what a release page and its checksum file say about a new version.

use std::fmt;

/// `major.minor.patch`. Anything else, such as a preview, is not a version to update to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Version([u32; 3]);

impl Version {
    /// Accepts `1.2.3` and the tag `v1.2.3`.
    pub fn parse(text: &str) -> Option<Self> {
        let mut parts = text.strip_prefix('v').unwrap_or(text).split('.');
        let mut number = || {
            parts
                .next()
                .filter(|part| part.bytes().all(|byte| byte.is_ascii_digit()))?
                .parse()
                .ok()
        };
        let version = Self([number()?, number()?, number()?]);
        parts.next().is_none().then_some(version)
    }
}

impl fmt::Display for Version {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let [major, minor, patch] = self.0;
        write!(formatter, "{major}.{minor}.{patch}")
    }
}

/// Splits `<repository>/releases/tag/<tag>` into the repository and the version of the tag.
pub fn release_of(address: &str) -> Option<(&str, Version)> {
    let (repository, tag) = address.rsplit_once("/releases/tag/")?;
    Some((repository, Version::parse(tag)?))
}

/// The SHA-256 of `file` according to the output of `sha256sum`.
pub fn digest_of(sums: &str, file: &str) -> Option<[u8; 32]> {
    let digest = sums.lines().find_map(|line| {
        let (digest, name) = line.trim_end().split_once(' ')?;
        // The second separator is a space for text and an asterisk for binary mode.
        (name.strip_prefix([' ', '*'])? == file).then_some(digest)
    })?;
    if digest.len() != 64 || !digest.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    let mut bytes = [0; 32];
    for (index, byte) in bytes.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&digest[index * 2..][..2], 16).ok()?;
    }
    Some(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_compare_by_number() {
        let version = |text| Version::parse(text).unwrap();
        assert!(version("1.10.0") > version("v1.9.9"));
        assert!(version("2.0.0") > version("1.99.99"));
        assert_eq!(version("v1.0.2"), version("1.0.2"));
        assert_eq!(version("v1.0.2").to_string(), "1.0.2");
        for text in [
            "",
            "v",
            "1",
            "1.2",
            "1.2.3.4",
            "1.2.x",
            "1.2.3-rc1",
            "1.2.",
            "+1.2.3",
            "vv1.2.3",
            "1.2.99999999999",
        ] {
            assert_eq!(Version::parse(text), None, "{text}");
        }
    }

    #[test]
    fn reads_release_addresses() {
        let (repository, version) =
            release_of("https://github.com/a/b/releases/tag/v1.2.3").unwrap();
        assert_eq!(repository, "https://github.com/a/b");
        assert_eq!(version.to_string(), "1.2.3");
        assert_eq!(release_of("https://github.com/a/b/releases"), None);
        assert_eq!(
            release_of("https://github.com/a/b/releases/tag/v1.2.3/x"),
            None
        );
    }

    #[test]
    fn finds_digests() {
        let (one, two) = ("ab".repeat(32), "0F".repeat(32));
        let sums = format!("{one}  a-setup.exe\r\n{two} *b-setup.exe\nshort  c\n");
        assert_eq!(digest_of(&sums, "a-setup.exe"), Some([0xab; 32]));
        assert_eq!(digest_of(&sums, "b-setup.exe"), Some([0x0f; 32]));
        for missing in ["setup.exe", "c", "", "a-setup.exe.txt"] {
            assert_eq!(digest_of(&sums, missing), None, "{missing}");
        }
        assert_eq!(digest_of(&format!("{}  x", "é".repeat(32)), "x"), None);
    }
}
