//! Groups file extensions into broad kinds and gives each kind and folder depth a colour.

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[repr(u8)]
pub enum Category {
    Video,
    Image,
    Audio,
    Document,
    Archive,
    /// Installers, disk images and virtual machine disks.
    DiskImage,
    Program,
    Code,
    Data,
    System,
    Other,
}

impl Category {
    pub const ALL: [Self; 11] = [
        Self::Video,
        Self::Image,
        Self::Audio,
        Self::Document,
        Self::Archive,
        Self::DiskImage,
        Self::Program,
        Self::Code,
        Self::Data,
        Self::System,
        Self::Other,
    ];

    /// Plural UI label, e.g. `Videos`, `Disk images`, `Programs`.
    pub fn label(self) -> &'static str {
        todo!()
    }

    /// Classifies a lowercase extension without its dot.
    pub fn of_extension(_extension: &str) -> Self {
        todo!()
    }
}

/// Straight-alpha sRGB.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rgb(pub u8, pub u8, pub u8);

impl Rgb {
    /// Linear blend in sRGB; `t` = 0 gives `self`.
    pub fn mix(self, _other: Self, _t: f32) -> Self {
        todo!()
    }
    /// WCAG relative luminance, 0..=1.
    pub fn luminance(self) -> f32 {
        todo!()
    }
    /// Near-black or white, whichever has the higher WCAG contrast.
    pub fn text_color(self) -> Self {
        todo!()
    }
}

/// Fill for a file of `category`.
pub fn category_color(_category: Category, _dark: bool) -> Rgb {
    todo!()
}

/// Fill for nesting `depth`, cycling through the classic SpaceMonger-style sequence of hues.
pub fn depth_color(_depth: usize, _dark: bool) -> Rgb {
    todo!()
}

/// Fill by last-write age: recently changed files are warm, old ones cool, unknown neutral grey.
pub fn age_color(_modified: Option<u32>, _now: i64, _dark: bool) -> Rgb {
    todo!()
}

/// Legend entries for [`age_color`], newest first, e.g. `("Past week", colour)`.
pub fn age_legend(_dark: bool) -> Vec<(&'static str, Rgb)> {
    todo!()
}
