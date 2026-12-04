//! 介面語言（2026-12-02 使用者要求：文字不要寫死在程式碼裡，要能在設定裡換語言）
//!
//! 做法：
//! - **原文就是繁體中文**，直接寫在程式碼裡當「查表的鑰匙」：Slint 用 `@tr("…")`，Rust 用 [`tr`]／[`trf`]／[`trn`]。
//!   這樣讀程式碼時看得懂，也不用另外維護一份「代號 → 中文」的表。
//! - 其他語言放在 `translations/<語言>/LC_MESSAGES/haze.po`（gettext 格式，翻譯工具都看得懂）。
//!   Slint 的部分在編譯時打包進去（build.rs 的 `with_bundled_translations`），
//!   Rust 的部分用同一份 .po（[`include_str!`] 進來，第一次用到時解析），所以每種語言只有一個檔要改。
//! - .po 不分「內容（context）」：同一句中文在哪個畫面都翻成同一句（build.rs 設 `DefaultTranslationContext::None`）。
//! - 換語言：Slint 畫面上的字立刻換（`@tr` 會自己重算）；Rust 組好送進畫面的字（例如鎖定後的標題、工作列提示）
//!   要等下次產生時才換，見各呼叫處。
//!
//! 新增一種語言：在 [`Language`] 加一項、`translations/` 下加一個資料夾、[`po_source`] 加一行 include_str!。
//! 新增或修改一句中文：記得到每個 .po 加上（或更新）那句的翻譯；沒翻到的會直接顯示中文原文。

use std::cell::Cell;
use std::collections::HashMap;
use std::fmt::Display;
use std::sync::OnceLock;

use serde::{Deserialize, Serialize};

/// 實際用的語言
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Language {
    /// 原文
    ZhTw,
    En,
}

impl Language {
    pub const ALL: [Language; 2] = [Language::ZhTw, Language::En];

    /// Slint 打包翻譯用的名字（= translations/ 底下的資料夾名稱）；原文是空字串
    pub fn slint_code(self) -> &'static str {
        match self {
            Language::ZhTw => "",
            Language::En => "en",
        }
    }

    /// 用那個語言自己寫的名字（選單上用，不翻譯）
    pub fn label(self) -> &'static str {
        match self {
            Language::ZhTw => "繁體中文",
            Language::En => "English",
        }
    }
}

/// 設定裡存的語言選擇
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LanguageSetting {
    /// 跟著 Windows 的語言：中文（任何地區）用繁體中文，其他用英文
    #[default]
    System,
    ZhTw,
    En,
}

impl LanguageSetting {
    pub fn resolve(self) -> Language {
        match self {
            LanguageSetting::System => from_locale(&system_locale()),
            LanguageSetting::ZhTw => Language::ZhTw,
            LanguageSetting::En => Language::En,
        }
    }
}

/// 地區代碼（例如 `zh-TW`、`en-US`）→ 語言
pub fn from_locale(locale: &str) -> Language {
    if locale.to_ascii_lowercase().starts_with("zh") { Language::ZhTw } else { Language::En }
}

fn system_locale() -> String {
    use windows::Win32::Globalization::GetUserDefaultLocaleName;
    let mut buf = [0u16; 85];
    let n = unsafe { GetUserDefaultLocaleName(&mut buf) };
    if n <= 1 {
        return String::new();
    }
    String::from_utf16_lossy(&buf[..(n as usize - 1)])
}

thread_local! {
    static CURRENT: Cell<Language> = const { Cell::new(Language::ZhTw) };
}

/// 程式一開始呼叫一次（任何畫面建立之前或之後都可以）
pub fn init(setting: LanguageSetting) {
    set_language(setting.resolve());
}

pub fn current() -> Language {
    CURRENT.with(|c| c.get())
}

/// 換語言：Slint 畫面上的字立刻換；Rust 端之後呼叫 [`tr`] 拿到的是新語言。
pub fn set_language(lang: Language) {
    CURRENT.with(|c| c.set(lang));
    apply_to_slint(lang);
}

/// Slint 要「至少建立過一個畫面」之後才選得了語言（它在建立畫面時才登記有哪些翻譯）。
/// 還沒有的話，先建一個不顯示的小提示畫面再選。
fn apply_to_slint(lang: Language) {
    use slint::SelectBundledTranslationError as E;
    match slint::select_bundled_translation(lang.slint_code()) {
        Ok(()) => {}
        Err(E::NoTranslationsBundled) => {
            // 建立元件就會登記翻譯；不 show 就不會出現視窗
            if crate::ui::ToastWindow::new().is_ok() {
                if let Err(e) = slint::select_bundled_translation(lang.slint_code()) {
                    crate::log_error!("切換畫面語言失敗：{e}");
                }
            }
        }
        Err(e) => crate::log_error!("切換畫面語言失敗：{e}"),
    }
}

// ───────────────────────── Rust 端的翻譯 ─────────────────────────

/// 翻譯一句（找不到就回原文）
pub fn tr(msgid: &str) -> String {
    lookup(current(), msgid, None, 1).unwrap_or_else(|| msgid.to_string())
}

/// 翻譯後把 `{}`（依序）或 `{0}`、`{1}`（指定位置）換成參數。跟 Slint 的 `@tr("…{}…", x)` 同一套寫法。
pub fn trf(msgid: &str, args: &[&dyn Display]) -> String {
    format_args_into(&tr(msgid), args, None)
}

/// 有數量的句子：`{n}` 換成數量，英文依單複數挑 `msgid`／`msgid_plural` 的翻譯。
/// 中文沒有單複數，原文一律用 `msgid`。
pub fn trn(msgid: &str, msgid_plural: &str, n: i64, args: &[&dyn Display]) -> String {
    let lang = current();
    let text = match lookup(lang, msgid, Some(msgid_plural), n) {
        Some(t) => t,
        None if lang == Language::ZhTw => msgid.to_string(),
        None => (if n == 1 { msgid } else { msgid_plural }).to_string(),
    };
    format_args_into(&text, args, Some(n))
}

fn format_args_into(text: &str, args: &[&dyn Display], n: Option<i64>) -> String {
    let mut out = String::with_capacity(text.len() + 16);
    let mut next = 0usize;
    let mut rest = text;
    while let Some(start) = rest.find('{') {
        out.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        let Some(end) = after.find('}') else {
            out.push_str(&rest[start..]);
            return out;
        };
        let key = &after[..end];
        let piece = if key.is_empty() {
            let a = args.get(next).map(|a| a.to_string());
            next += 1;
            a
        } else if key == "n" {
            n.map(|n| n.to_string())
        } else {
            key.parse::<usize>().ok().and_then(|i| args.get(i)).map(|a| a.to_string())
        };
        match piece {
            Some(p) => out.push_str(&p),
            None => {
                out.push('{');
                out.push_str(key);
                out.push('}');
            }
        }
        rest = &after[end + 1..];
    }
    out.push_str(rest);
    out
}

struct Entry {
    plural: Option<String>,
    strs: Vec<String>,
}

type Catalog = HashMap<String, Entry>;

fn po_source(lang: Language) -> Option<&'static str> {
    match lang {
        Language::ZhTw => None,
        Language::En => Some(include_str!("../translations/en/LC_MESSAGES/haze.po")),
    }
}

fn catalog(lang: Language) -> Option<&'static Catalog> {
    static EN: OnceLock<Catalog> = OnceLock::new();
    let src = po_source(lang)?;
    Some(match lang {
        Language::En => EN.get_or_init(|| parse_po(src)),
        Language::ZhTw => return None,
    })
}

fn lookup(lang: Language, msgid: &str, plural: Option<&str>, n: i64) -> Option<String> {
    let e = catalog(lang)?.get(msgid)?;
    let idx = match (plural, &e.plural) {
        // 英文的單複數規則：n == 1 是單數
        (Some(_), Some(_)) => usize::from(n != 1),
        _ => 0,
    };
    let s = e.strs.get(idx).or_else(|| e.strs.first())?;
    (!s.is_empty()).then(|| s.clone())
}

/// 最小的 .po 解析：msgid、msgid_plural、msgstr、msgstr[N]、續行、跳脫字元。忽略註解和 msgctxt。
fn parse_po(src: &str) -> Catalog {
    #[derive(PartialEq)]
    enum Field {
        None,
        Id,
        Plural,
        Str(usize),
        Ctx,
    }
    let mut out = Catalog::new();
    let mut id = String::new();
    let mut plural: Option<String> = None;
    let mut strs: Vec<String> = Vec::new();
    let mut field = Field::None;
    let mut have = false;

    let mut flush = |id: &mut String, plural: &mut Option<String>, strs: &mut Vec<String>, have: &mut bool| {
        if *have && !id.is_empty() {
            out.insert(std::mem::take(id), Entry { plural: plural.take(), strs: std::mem::take(strs) });
        }
        id.clear();
        *plural = None;
        strs.clear();
        *have = false;
    };

    for line in src.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let (key, rest) = match line.find(' ') {
            Some(i) if !line.starts_with('"') => (&line[..i], line[i + 1..].trim()),
            _ => ("", line),
        };
        let value = unquote(rest);
        match key {
            "msgctxt" => {
                flush(&mut id, &mut plural, &mut strs, &mut have);
                field = Field::Ctx;
            }
            "msgid" => {
                if field != Field::Ctx {
                    flush(&mut id, &mut plural, &mut strs, &mut have);
                }
                id = value;
                have = true;
                field = Field::Id;
            }
            "msgid_plural" => {
                plural = Some(value);
                field = Field::Plural;
            }
            "msgstr" => {
                strs = vec![value];
                field = Field::Str(0);
            }
            k if k.starts_with("msgstr[") => {
                let i: usize = k[7..k.len() - 1].parse().unwrap_or(0);
                if strs.len() <= i {
                    strs.resize(i + 1, String::new());
                }
                strs[i] = value;
                field = Field::Str(i);
            }
            "" => match field {
                Field::Id => id.push_str(&value),
                Field::Plural => plural.get_or_insert_with(String::new).push_str(&value),
                Field::Str(i) => strs[i].push_str(&value),
                Field::None | Field::Ctx => {}
            },
            _ => {}
        }
    }
    flush(&mut id, &mut plural, &mut strs, &mut have);
    out
}

fn unquote(s: &str) -> String {
    let s = s.trim();
    let inner = s.strip_prefix('"').and_then(|s| s.strip_suffix('"')).unwrap_or(s);
    let mut out = String::with_capacity(inner.len());
    let mut chars = inner.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('n') => out.push('\n'),
            Some('t') => out.push('\t'),
            Some('"') => out.push('"'),
            Some('\\') => out.push('\\'),
            Some(o) => {
                out.push('\\');
                out.push(o);
            }
            None => out.push('\\'),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"
# 註解
msgid ""
msgstr ""
"Content-Type: text/plain; charset=UTF-8\n"

msgid "已鎖定"
msgstr "Locked"

msgid "第一行\n"
"第二行"
msgstr "Line one\n"
"line two"

msgid "已鎖定 {n} 個視窗"
msgid_plural "已鎖定 {n} 個視窗"
msgstr[0] "{n} window locked"
msgstr[1] "{n} windows locked"

msgid "沒翻"
msgstr ""
"#;

    #[test]
    fn parses_simple_multiline_and_plural() {
        let c = parse_po(SAMPLE);
        assert_eq!(c["已鎖定"].strs, vec!["Locked"]);
        assert_eq!(c["第一行\n第二行"].strs, vec!["Line one\nline two"]);
        let p = &c["已鎖定 {n} 個視窗"];
        assert_eq!(p.strs, vec!["{n} window locked", "{n} windows locked"]);
        // 標頭（msgid 空字串）不收
        assert!(!c.contains_key(""));
    }

    #[test]
    fn formats_positional_and_sequential() {
        assert_eq!(format_args_into("{} 和 {}", &[&1, &"b"], None), "1 和 b");
        assert_eq!(format_args_into("{1} then {0}", &[&"a", &"b"], None), "b then a");
        assert_eq!(format_args_into("{n} 個", &[], Some(3)), "3 個");
        // 參數不夠：原樣留著，不要整句不見
        assert_eq!(format_args_into("{} {}", &[&"x"], None), "x {}");
    }

    #[test]
    fn locale_mapping() {
        assert_eq!(from_locale("zh-TW"), Language::ZhTw);
        assert_eq!(from_locale("zh-CN"), Language::ZhTw);
        assert_eq!(from_locale("en-US"), Language::En);
        assert_eq!(from_locale("ja-JP"), Language::En);
        assert_eq!(from_locale(""), Language::En);
    }

    #[test]
    fn english_catalog_has_no_empty_or_broken_entries() {
        // 真正的 en.po：每一句都有翻譯，{} 的數量跟原文一樣
        let c = parse_po(po_source(Language::En).unwrap());
        assert!(c.len() > 50, "en.po 只有 {} 句", c.len());
        for (id, e) in &c {
            for s in &e.strs {
                assert!(!s.is_empty(), "沒翻譯：{id}");
                assert_eq!(id.matches("{}").count(), s.matches("{}").count(), "{{}} 數量不同：{id}");
            }
        }
    }

    #[test]
    fn every_rust_and_slint_string_is_translated() {
        // 掃一遍原始碼裡的 tr("…")、trf("…")、trn("…")、@tr("…")，每一句都要在 en.po 裡找得到
        let c = parse_po(po_source(Language::En).unwrap());
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let mut missing = Vec::new();
        for dir in ["src", "ui"] {
            for path in walk(&root.join(dir)) {
                // 這個檔案自己的說明和測試資料不算
                if path.ends_with("i18n.rs") {
                    continue;
                }
                let text = std::fs::read_to_string(&path).unwrap_or_default();
                for id in extract_msgids(&text) {
                    if !c.contains_key(&id) {
                        missing.push(format!("{}：{id}", path.file_name().unwrap().to_string_lossy()));
                    }
                }
            }
        }
        assert!(missing.is_empty(), "en.po 缺這些句子：\n{}", missing.join("\n"));
    }

    fn walk(dir: &std::path::Path) -> Vec<std::path::PathBuf> {
        let mut out = Vec::new();
        for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let p = e.path();
            if p.is_dir() {
                out.extend(walk(&p));
            } else if matches!(p.extension().and_then(|x| x.to_str()), Some("rs" | "slint")) {
                out.push(p);
            }
        }
        out
    }

    /// 抓 `tr("…"`、`trf("…"`、`trn("…", "…"`、`@tr("…"` 的第一個字串（還有 trn 的第二個）。
    fn extract_msgids(text: &str) -> Vec<String> {
        let mut out = Vec::new();
        for pat in ["@tr(\"", "tr(\"", "trf(\"", "trn(\""] {
            let mut rest = text;
            while let Some(i) = rest.find(pat) {
                // 「tr("」也會配到「@tr("」「i18n::tr("」：前一個字元是英數字或底線就不算
                let before = rest[..i].chars().last();
                let ok = pat.starts_with('@') || !before.is_some_and(|c| c.is_alphanumeric() || c == '_' || c == '@');
                let after = &rest[i + pat.len()..];
                if let Some((s, tail)) = read_string(after) {
                    if ok {
                        out.push(s);
                        if pat == "trn(\"" {
                            if let Some((p, _)) = tail.trim_start().strip_prefix(',').and_then(|t| t.trim_start().strip_prefix('"')).and_then(read_string) {
                                out.push(p);
                            }
                        }
                    }
                }
                rest = after;
            }
        }
        out
    }

    /// 讀到下一個沒跳脫的 `"` 為止，回 (內容, 剩下的)
    fn read_string(s: &str) -> Option<(String, &str)> {
        let mut prev_backslash = false;
        for (i, c) in s.char_indices() {
            if c == '"' && !prev_backslash {
                return Some((unquote(&format!("\"{}\"", &s[..i])), &s[i + 1..]));
            }
            prev_backslash = c == '\\' && !prev_backslash;
        }
        None
    }
}
