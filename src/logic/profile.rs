//! 上鎖設定的兩層解析（ADR-0006）
//!
//! 對外約定見 docs/architecture.md。

use super::settings::Settings;
use crate::model::LockProfile;

/// 解析這次上鎖要用的設定：先找符合的程式規則，規則裡留空（None）的欄位沿用全域預設；
/// 沒有符合的規則就整組用全域預設。
///
/// 比對只看執行檔「檔名」、不分大小寫：規則 `chrome.exe` 對得到 `C:\...\Chrome.EXE`。
/// 規則寫成完整路徑也一樣只取檔名比對。有多條規則符合時，用清單裡第一條。
pub fn resolve(settings: &Settings, exe_path: &str) -> LockProfile {
    let global = settings.global;
    let name = file_name(exe_path);
    if name.is_empty() {
        return global;
    }
    let name = name.to_lowercase();
    match settings.app_rules.iter().find(|r| file_name(&r.exe).to_lowercase() == name) {
        Some(rule) => LockProfile {
            veil: rule.veil.unwrap_or(global.veil),
            audio: rule.audio.unwrap_or(global.audio),
            title: rule.title.unwrap_or(global.title),
        },
        None => global,
    }
}

/// 取路徑最後一段。`\` 和 `/` 都當分隔符號，前後空白去掉。
fn file_name(path: &str) -> &str {
    let path = path.trim();
    path.rsplit(['\\', '/']).next().unwrap_or(path).trim()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::logic::settings::AppRule;
    use crate::model::{AudioPolicy, TitleDisclosure, VeilStyle};

    fn global() -> LockProfile {
        LockProfile { veil: VeilStyle::Frosted, audio: AudioPolicy::Ignore, title: TitleDisclosure::AppName }
    }

    fn settings(rules: Vec<AppRule>) -> Settings {
        Settings { global: global(), app_rules: rules, ..Settings::default() }
    }

    fn rule(exe: &str, veil: Option<VeilStyle>, audio: Option<AudioPolicy>, title: Option<TitleDisclosure>) -> AppRule {
        AppRule { exe: exe.into(), veil, audio, title }
    }

    #[test]
    fn no_rules_uses_global() {
        assert_eq!(resolve(&settings(vec![]), r"C:\x\chrome.exe"), global());
    }

    #[test]
    fn matches_file_name_case_insensitive() {
        let s = settings(vec![rule("chrome.exe", Some(VeilStyle::Solid), None, None)]);
        let p = resolve(&s, r"C:\Program Files\Google\Chrome\Application\Chrome.EXE");
        assert_eq!(p.veil, VeilStyle::Solid);
        // 沒指定的欄位沿用全域
        assert_eq!(p.audio, AudioPolicy::Ignore);
        assert_eq!(p.title, TitleDisclosure::AppName);
    }

    #[test]
    fn all_fields_overridden() {
        let s = settings(vec![rule(
            "LINE.exe",
            Some(VeilStyle::Solid),
            Some(AudioPolicy::Mute),
            Some(TitleDisclosure::Locked),
        )]);
        let p = resolve(&s, r"C:\Users\u\AppData\Local\LINE\bin\line.exe");
        assert_eq!(p, LockProfile { veil: VeilStyle::Solid, audio: AudioPolicy::Mute, title: TitleDisclosure::Locked });
    }

    #[test]
    fn all_none_equals_global() {
        let s = settings(vec![rule("a.exe", None, None, None)]);
        assert_eq!(resolve(&s, r"C:\a.exe"), global());
    }

    #[test]
    fn rule_with_full_path_matches_by_name() {
        let s = settings(vec![rule(r"D:\Tools\App.exe", None, Some(AudioPolicy::Mute), None)]);
        assert_eq!(resolve(&s, r"C:\elsewhere\app.exe").audio, AudioPolicy::Mute);
        assert_eq!(resolve(&s, "app.exe").audio, AudioPolicy::Mute);
        assert_eq!(resolve(&s, "C:/forward/slash/APP.exe").audio, AudioPolicy::Mute);
    }

    #[test]
    fn no_partial_match() {
        let s = settings(vec![rule("chrome.exe", Some(VeilStyle::Solid), None, None)]);
        assert_eq!(resolve(&s, r"C:\x\notchrome.exe"), global());
        assert_eq!(resolve(&s, r"C:\chrome.exe\other.exe"), global());
        assert_eq!(resolve(&s, r"C:\x\chrome"), global());
    }

    #[test]
    fn first_matching_rule_wins() {
        let s = settings(vec![
            rule("x.exe", Some(VeilStyle::Solid), None, None),
            rule("X.EXE", Some(VeilStyle::Frosted), Some(AudioPolicy::Mute), None),
        ]);
        let p = resolve(&s, "x.exe");
        assert_eq!(p.veil, VeilStyle::Solid);
        assert_eq!(p.audio, AudioPolicy::Ignore);
    }

    #[test]
    fn empty_exe_and_empty_rule_never_match() {
        let s = settings(vec![rule("", Some(VeilStyle::Solid), None, None)]);
        assert_eq!(resolve(&s, ""), global());
        assert_eq!(resolve(&s, r"C:\dir\"), global());
        assert_eq!(resolve(&s, "a.exe"), global());
    }

    #[test]
    fn non_ascii_case_insensitive() {
        let s = settings(vec![rule("ÄPP.exe", Some(VeilStyle::Solid), None, None)]);
        assert_eq!(resolve(&s, r"C:\äpp.EXE").veil, VeilStyle::Solid);
    }
}
