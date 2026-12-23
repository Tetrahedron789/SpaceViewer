//! User preferences, stored as JSON.

use crate::tree::SizeMetric;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Theme {
    #[default]
    System,
    Light,
    Dark,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ColorMode {
    /// By kind of file.
    #[default]
    Kind,
    /// By nesting depth, as SpaceMonger did.
    Depth,
    /// By last write time.
    Age,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Density {
    Low,
    #[default]
    Medium,
    High,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Placement {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
    pub maximized: bool,
}

/// Every field has a default so that files from other versions keep loading.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub theme: Theme,
    pub color_mode: ColorMode,
    pub density: Density,
    pub metric: SizeMetric,
    pub show_free: bool,
    pub show_pane: bool,
    pub pane_width: f64,
    pub animate: bool,
    pub confirm_recycle: bool,
    /// Read the Master File Table directly when running as administrator.
    pub fast_scan: bool,
    /// Look for a new version once a day.
    pub check_updates: bool,
    /// When that was last done, in seconds since the Unix epoch.
    pub last_check: i64,
    pub placement: Option<Placement>,
    /// Most recent first.
    pub recent: Vec<String>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            theme: Theme::default(),
            color_mode: ColorMode::default(),
            density: Density::default(),
            metric: SizeMetric::default(),
            show_free: true,
            show_pane: true,
            pane_width: 340.0,
            animate: true,
            confirm_recycle: true,
            fast_scan: true,
            check_updates: true,
            last_check: 0,
            placement: None,
            recent: Vec::new(),
        }
    }
}

impl Settings {
    pub const MAX_RECENT: usize = 8;
    pub const PANE_RANGE: (f64, f64) = (330.0, 640.0);

    /// Unreadable or partly invalid input falls back to defaults, field by field.
    pub fn from_json(text: &str) -> Self {
        let mut settings: Self = serde_json::from_str(text).unwrap_or_else(|_| {
            let mut merged = serde_json::to_value(Self::default()).expect("settings serialize");
            if let Ok(serde_json::Value::Object(saved)) = serde_json::from_str(text) {
                for (key, value) in saved {
                    let previous = merged[&key].clone();
                    if previous.is_null() && key != "placement" {
                        continue;
                    }
                    merged[&key] = value;
                    if serde_json::from_value::<Self>(merged.clone()).is_err() {
                        merged[&key] = previous;
                    }
                }
            }
            serde_json::from_value(merged).unwrap_or_default()
        });
        settings.normalize();
        settings
    }

    pub fn to_json(&self) -> String {
        serde_json::to_string_pretty(self).expect("settings serialize")
    }

    /// What to store when `latest` was stored by somebody else since `base` was read: this
    /// window's own changes on top of theirs.
    pub fn rebase(&self, base: &Self, latest: &Self) -> Self {
        let mine = serde_json::to_value(self).expect("settings serialize");
        let base_recent = &base.recent;
        let base = serde_json::to_value(base).expect("settings serialize");
        let mut merged = serde_json::to_value(latest).expect("settings serialize");
        for (key, value) in mine.as_object().expect("settings are an object") {
            if base[key] != *value {
                merged[key] = value.clone();
            }
        }
        let mut merged: Self =
            serde_json::from_value(merged).expect("every field comes from valid settings");
        merged.recent = latest.recent.clone();
        // What was opened here since then stands ahead of what is left of the old list.
        let opened = (0..=self.recent.len())
            .find(|&count| {
                let (new, old) = self.recent.split_at(count);
                let is_new =
                    |path: &&String| new.iter().any(|item| item.eq_ignore_ascii_case(path));
                old.iter().eq(base_recent
                    .iter()
                    .filter(|path| !is_new(path))
                    .take(old.len()))
            })
            .expect("matches when everything is new");
        for path in self.recent[..opened].iter().rev() {
            merged.remember(path);
        }
        merged
    }

    pub fn remember(&mut self, path: &str) {
        self.recent.retain(|item| !item.eq_ignore_ascii_case(path));
        self.recent.insert(0, path.to_owned());
        self.recent.truncate(Self::MAX_RECENT);
    }

    fn normalize(&mut self) {
        let (min, max) = Self::PANE_RANGE;
        self.pane_width = if self.pane_width.is_finite() {
            self.pane_width.clamp(min, max)
        } else {
            Self::default().pane_width
        };
        self.recent.truncate(Self::MAX_RECENT);
        if self.placement.is_some_and(|p| {
            p.width < 200
                || p.height < 200
                || p.width > 32_000
                || p.height > 32_000
                || p.x.abs() > 100_000
                || p.y.abs() > 100_000
        }) {
            self.placement = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_changes_of_other_windows() {
        let base = Settings::default();
        let latest = Settings {
            confirm_recycle: false,
            theme: Theme::Light,
            ..base.clone()
        };
        let mine = Settings {
            theme: Theme::Dark,
            pane_width: 400.0,
            ..base.clone()
        };
        let merged = mine.rebase(&base, &latest);
        assert_eq!(merged.theme, Theme::Dark);
        assert_eq!(merged.pane_width, 400.0);
        assert!(!merged.confirm_recycle);
        assert_eq!(base.rebase(&base, &latest), latest);
    }

    #[test]
    fn keeps_folders_opened_in_other_windows() {
        let recent = |paths: &[&str]| Settings {
            recent: paths.iter().map(|&path| path.into()).collect(),
            ..Settings::default()
        };
        let merge = |mine: &[&str], base: &[&str], latest: &[&str]| {
            recent(mine).rebase(&recent(base), &recent(latest)).recent
        };
        assert_eq!(merge(&["E"], &[], &["D"]), ["E", "D"]);
        assert_eq!(
            merge(&["E", "A", "B"], &["A", "B"], &["D", "A", "B"]),
            ["E", "D", "A", "B"]
        );
        assert_eq!(
            merge(&["B", "A"], &["A", "B"], &["D", "A", "B"]),
            ["B", "D", "A"]
        );
        assert_eq!(
            merge(&["A", "E", "B"], &["A", "B"], &["D", "A", "B"]),
            ["A", "E", "D", "B"]
        );
        assert_eq!(merge(&["A"], &["A"], &["D", "A"]), ["D", "A"]);
        let many: Vec<_> = (0..20).map(|i| i.to_string()).collect();
        let many: Vec<_> = many.iter().map(String::as_str).collect();
        assert_eq!(merge(&many, &[], &["D"]).len(), Settings::MAX_RECENT);
    }

    #[test]
    fn round_trips() {
        let mut settings = Settings {
            theme: Theme::Dark,
            density: Density::High,
            ..Settings::default()
        };
        settings.remember("C:\\");
        assert_eq!(Settings::from_json(&settings.to_json()), settings);
    }

    #[test]
    fn survives_damage() {
        assert_eq!(Settings::from_json("not json"), Settings::default());
        let settings = Settings::from_json(
            r#"{"theme":"Dark","density":"Extreme","pane_width":9999,"unknown":1,
                "placement":{"x":0,"y":0,"width":0,"height":0,"maximized":false}}"#,
        );
        assert_eq!(settings.theme, Theme::Dark);
        assert_eq!(settings.density, Density::Medium);
        assert_eq!(settings.pane_width, Settings::PANE_RANGE.1);
        assert_eq!(settings.placement, None);
    }

    #[test]
    fn recents_are_unique_and_bounded() {
        let mut settings = Settings::default();
        for index in 0..12 {
            settings.remember(&format!("C:\\{index}"));
        }
        settings.remember("c:\\11");
        assert_eq!(settings.recent.len(), Settings::MAX_RECENT);
        assert_eq!(settings.recent[0], "c:\\11");
        assert_eq!(settings.recent[1], "C:\\10");
    }
}
