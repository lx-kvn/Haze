//! 設定檔
//!
//! 對外約定見 docs/architecture.md。

use std::io;
use std::path::Path;

use serde::{Deserialize, Serialize};

use super::paths;
use crate::model::{AudioPolicy, Hotkey, LockProfile, TitleDisclosure, VeilColors, VeilStyle};

/// 設定。存成 JSON；檔案裡少了哪個欄位，那個欄位就用預設值（`#[serde(default)]`），
/// 這樣之後加新欄位，舊的設定檔還是讀得進來。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// 全域預設（ADR-0006）
    pub global: LockProfile,
    /// 程式規則：第二版才有 UI，資料結構先留
    pub app_rules: Vec<AppRule>,
    pub colors: VeilColors,
    pub lock_hotkey: Hotkey,
    pub unlock_all_hotkey: Hotkey,
    /// 預設 true（ADR-0013）
    pub autostart: bool,
    pub onboarding_done: bool,
    /// 介面語言（src/i18n.rs）；預設跟著 Windows
    pub language: crate::i18n::LanguageSetting,
    /// 深淺色；預設跟著 Windows
    pub appearance: Appearance,
    /// 「詳細紀錄」：連上鎖、解鎖和被鎖程式的檔名都記（ADR-0021）。預設關：不留使用紀錄
    pub detailed_log: bool,
}

/// 深淺色的選擇
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Appearance {
    #[default]
    System,
    Light,
    Dark,
}

impl Appearance {
    /// 實際用的深淺色（`system` = Windows 目前的設定）
    pub fn resolve(self, system: crate::model::ColorScheme) -> crate::model::ColorScheme {
        match self {
            Appearance::System => system,
            Appearance::Light => crate::model::ColorScheme::Light,
            Appearance::Dark => crate::model::ColorScheme::Dark,
        }
    }
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            global: LockProfile::default(),
            app_rules: Vec::new(),
            colors: VeilColors::default(),
            lock_hotkey: Hotkey::DEFAULT_LOCK,
            unlock_all_hotkey: Hotkey::DEFAULT_UNLOCK_ALL,
            autostart: true,
            onboarding_done: false,
            language: crate::i18n::LanguageSetting::System,
            appearance: Appearance::System,
            detailed_log: false,
        }
    }
}

/// 程式規則（ADR-0006）：`None` 的欄位沿用全域預設。
#[derive(Clone, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct AppRule {
    /// 執行檔名稱（例如 `chrome.exe`），也可以是完整路徑，比對時只看檔名、不分大小寫。
    pub exe: String,
    pub veil: Option<VeilStyle>,
    pub audio: Option<AudioPolicy>,
    pub title: Option<TitleDisclosure>,
}

impl Settings {
    /// 讀不到、或內容壞掉時，回傳預設值。
    pub fn load(path: &Path) -> Settings {
        std::fs::read(path)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default()
    }

    pub fn save(&self, path: &Path) -> io::Result<()> {
        let bytes = serde_json::to_vec_pretty(self).map_err(io::Error::other)?;
        paths::write_atomic(path, &bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Rgba;

    #[test]
    fn defaults() {
        let s = Settings::default();
        assert!(s.autostart);
        assert!(!s.onboarding_done);
        assert_eq!(s.lock_hotkey, Hotkey::DEFAULT_LOCK);
        assert_eq!(s.unlock_all_hotkey, Hotkey::DEFAULT_UNLOCK_ALL);
        assert_eq!(s.global, LockProfile::default());
        assert!(s.app_rules.is_empty());
    }

    #[test]
    fn missing_file_gives_defaults() {
        let dir = paths::test_dir("settings-missing");
        assert_eq!(Settings::load(&dir.join("nope.json")), Settings::default());
    }

    #[test]
    fn corrupt_file_gives_defaults() {
        let dir = paths::test_dir("settings-corrupt");
        let p = dir.join("settings.json");
        for bad in [&b"{not json"[..], b"", b"[]", b"null", b"{\"autostart\": \"yes\"}", &[0xFF, 0xFE, 0x00]] {
            std::fs::write(&p, bad).unwrap();
            assert_eq!(Settings::load(&p), Settings::default());
        }
    }

    #[test]
    fn partial_file_fills_defaults() {
        let dir = paths::test_dir("settings-partial");
        let p = dir.join("settings.json");
        std::fs::write(&p, br#"{"onboarding_done": true, "unknown_future_field": 1}"#).unwrap();
        let s = Settings::load(&p);
        assert!(s.onboarding_done);
        assert!(s.autostart);
        assert_eq!(s.lock_hotkey, Hotkey::DEFAULT_LOCK);
    }

    #[test]
    fn roundtrip() {
        let dir = paths::test_dir("settings-roundtrip");
        let p = dir.join("settings.json");
        let s = Settings {
            global: LockProfile { veil: VeilStyle::Solid, audio: AudioPolicy::Mute, title: TitleDisclosure::Locked },
            app_rules: vec![AppRule {
                exe: "chrome.exe".into(),
                veil: Some(VeilStyle::Frosted),
                audio: None,
                title: Some(TitleDisclosure::OriginalTitle),
            }],
            colors: VeilColors { solid_light: Rgba::hex(0x123456, 200), ..VeilColors::default() },
            lock_hotkey: Hotkey { modifiers: 2, vk: 0x41 },
            unlock_all_hotkey: Hotkey { modifiers: 3, vk: 0x42 },
            autostart: false,
            onboarding_done: true,
            language: crate::i18n::LanguageSetting::En,
            appearance: Appearance::Dark,
            detailed_log: true,
        };
        s.save(&p).unwrap();
        assert_eq!(Settings::load(&p), s);
    }
}
