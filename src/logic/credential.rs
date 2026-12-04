//! 主密碼（ADR-0003、0011）
//!
//! 只存 Argon2id（argon2 crate 預設參數：m=19 MiB、t=2、p=1）加隨機鹽的雜湊，用 PHC 字串格式，
//! 參數和鹽都在字串裡，以後要調參數，舊的雜湊照樣驗得過。不存原文。
//!
//! 2026-12-01 拿掉救援碼（ADR-0011 改版）：忘記密碼改用 Windows Hello 或 Windows 帳號密碼確認本人。
//! 舊版存檔裡的 `recovery` 欄位讀的時候直接忽略。
//!
//! 2026-12-05 起主密碼只能是 4～12 位數字，解鎖時打滿位數就自動驗證（ADR-0022）。
//! 所以另外存位數（`digits`）。0.1.x 存的檔沒有這個欄位 = 舊格式主密碼：照樣驗得過，
//! 但 app 會要求改成數字主密碼才能上鎖。

use std::io;
use std::path::Path;

use argon2::Argon2;
use argon2::password_hash::{PasswordHash, PasswordHasher, PasswordVerifier, SaltString};
use rand::rngs::OsRng;
use serde::{Deserialize, Serialize};

use super::paths;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CredentialStore {
    /// 主密碼的 PHC 雜湊字串
    password: Option<String>,
    /// 主密碼幾位數（ADR-0022）。None = 0.1.x 設的舊格式主密碼，長相不知道
    #[serde(default, skip_serializing_if = "Option::is_none")]
    digits: Option<u8>,
}

/// 主密碼最少、最多幾位數（ADR-0022）
pub const MIN_DIGITS: usize = 4;
pub const MAX_DIGITS: usize = 12;

/// 是不是合格的新主密碼：全形數字當半形算，只能是 4～12 位數字。
pub fn is_valid_password(password: &str) -> bool {
    let n = normalize_width(password);
    (MIN_DIGITS..=MAX_DIGITS).contains(&n.chars().count()) && n.chars().all(|c| c.is_ascii_digit())
}

impl CredentialStore {
    /// 讀不到或壞掉時回傳「還沒設定」。
    /// （ADR-0001：能改壞或刪掉這個檔案的人，本來就在防護範圍之外。）
    pub fn load(path: &Path) -> Self {
        std::fs::read(path)
            .ok()
            .and_then(|b| serde_json::from_slice::<CredentialStore>(&b).ok())
            .filter(|s| s.password.as_deref().is_some_and(|h| PasswordHash::new(h).is_ok()))
            // 位數不合理（被改壞）就當舊格式：還是驗得過，只是會被要求重設
            .map(|mut s| {
                if s.digits.is_some_and(|d| !(MIN_DIGITS..=MAX_DIGITS).contains(&(d as usize))) {
                    s.digits = None;
                }
                s
            })
            .unwrap_or_default()
    }

    pub fn is_configured(&self) -> bool {
        self.password.is_some()
    }

    /// 0.1.x 設的舊格式主密碼（可能含英文、不知道幾位）：要先改成數字主密碼才能上鎖（ADR-0022）。
    pub fn is_legacy(&self) -> bool {
        self.password.is_some() && self.digits.is_none()
    }

    /// 解鎖時打到幾位就自動驗證。None = 還沒設定或舊格式（照舊按 Enter 送出）。
    pub fn digits(&self) -> Option<usize> {
        self.password.as_ref().and(self.digits).map(|d| d as usize)
    }

    /// 設定（或重設）主密碼並存檔。只收 4～12 位數字（[`is_valid_password`]），其他回 `InvalidInput`。
    ///
    /// 存檔失敗時記憶體裡的狀態不變，避免「畫面說設好了、重開卻還是舊密碼」。
    pub fn set_password(&mut self, path: &Path, password: &str) -> io::Result<()> {
        if !is_valid_password(password) {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "主密碼要是 4～12 位數字"));
        }
        let normalized = normalize_width(password);
        let next = CredentialStore {
            password: Some(hash(normalized.as_bytes())?),
            digits: Some(normalized.chars().count() as u8),
        };
        let bytes = serde_json::to_vec_pretty(&next).map_err(io::Error::other)?;
        paths::write_atomic(path, &bytes)?;
        *self = next;
        Ok(())
    }

    pub fn verify_password(&self, password: &str) -> bool {
        self.password.as_deref().is_some_and(|h| verify(h, normalize_width(password).as_bytes()))
    }
}

fn hash(secret: &[u8]) -> io::Result<String> {
    let salt = SaltString::generate(&mut OsRng);
    Argon2::default()
        .hash_password(secret, &salt)
        .map(|h| h.to_string())
        .map_err(|e| io::Error::other(e.to_string()))
}

fn verify(phc: &str, secret: &[u8]) -> bool {
    // 用存下來的參數驗證（PHC 字串裡有演算法、參數、鹽）
    PasswordHash::new(phc).is_ok_and(|h| Argon2::default().verify_password(secret, &h).is_ok())
}

/// 全形英數符號（U+FF01～U+FF5E）和全形空白換成半形。
/// 同一組密碼用全形或半形打都要算對，不然設定時開著全形、解鎖時是半形，就再也解不開了。
fn normalize_width(s: &str) -> String {
    s.chars()
        .map(|c| match c {
            '\u{FF01}'..='\u{FF5E}' => char::from_u32(c as u32 - 0xFEE0).unwrap_or(c),
            '\u{3000}' => ' ',
            _ => c,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn full_width_password_matches_half_width() {
        let dir = paths::test_dir("credential-width");
        let path = dir.join("credential.json");
        let mut store = CredentialStore::default();
        store.set_password(&path, "１２３４５６").unwrap();
        assert!(store.verify_password("123456"));
        assert!(store.verify_password("１２３４５６"));
        assert!(!store.verify_password("123457"));
        assert_eq!(store.digits(), Some(6));
        assert_eq!(normalize_width("中文　ａ"), "中文 a");
    }

    #[test]
    fn only_4_to_12_digits_are_valid() {
        for ok in ["0000", "1234", "123456789012", "１２３４"] {
            assert!(is_valid_password(ok), "{ok}");
        }
        for bad in ["", "123", "1234567890123", "abcd", "12a4", "12 34", "1234 ", "-123", "12.4", "١٢٣٤"] {
            assert!(!is_valid_password(bad), "{bad}");
        }
        // 不合格的不會存，也不會動到原本的狀態
        let dir = paths::test_dir("credential-invalid");
        let p = dir.join("credential.json");
        let mut s = CredentialStore::default();
        let e = s.set_password(&p, "abcd").unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::InvalidInput);
        assert!(!s.is_configured() && !p.exists());
    }

    #[test]
    fn unconfigured_rejects_everything() {
        let s = CredentialStore::default();
        assert!(!s.is_configured() && !s.is_legacy());
        assert_eq!(s.digits(), None);
        assert!(!s.verify_password(""));
        assert!(!s.verify_password("x"));
    }

    // argon2 在 debug 版一次要算一兩秒，所以把相關檢查集中在少數幾個測試裡。
    #[test]
    fn set_and_verify_password() {
        let dir = paths::test_dir("credential");
        let p = dir.join("credential.json");
        let mut s = CredentialStore::default();
        s.set_password(&p, "20261205").unwrap();
        assert!(s.is_configured() && !s.is_legacy());
        assert_eq!(s.digits(), Some(8));

        assert!(s.verify_password("20261205"));
        assert!(!s.verify_password("202612050"));
        assert!(!s.verify_password("2026120"));
        assert!(!s.verify_password(""));

        // 存檔不含原文，有位數
        let text = std::fs::read_to_string(&p).unwrap();
        assert!(!text.contains("20261205"));
        assert!(text.contains("$argon2id$"));
        assert!(text.contains(r#""digits": 8"#), "{text}");

        // 重開讀回來照樣驗得過
        let loaded = CredentialStore::load(&p);
        assert_eq!(loaded, s);
        assert!(loaded.verify_password("20261205"));
    }

    #[test]
    fn reset_invalidates_old_password() {
        let dir = paths::test_dir("credential-reset");
        let p = dir.join("credential.json");
        let mut s = CredentialStore::default();
        s.set_password(&p, "1111").unwrap();
        s.set_password(&p, "22222").unwrap();
        let loaded = CredentialStore::load(&p);
        assert!(!loaded.verify_password("1111"));
        assert!(loaded.verify_password("22222"));
        assert_eq!(loaded.digits(), Some(5));
    }

    /// 0.1.x 的檔：沒有位數（可能還有救援碼欄位），密碼可能含英文。照樣驗得過，但算舊格式。
    #[test]
    fn old_file_is_legacy_but_still_verifies() {
        let dir = paths::test_dir("credential-old");
        let p = dir.join("credential.json");
        let phc = hash(b"pw old").unwrap();
        let old = format!(r#"{{"password": "{phc}", "recovery": "$argon2id$whatever"}}"#);
        std::fs::write(&p, old).unwrap();
        let mut loaded = CredentialStore::load(&p);
        assert!(loaded.is_configured() && loaded.is_legacy());
        assert_eq!(loaded.digits(), None);
        assert!(loaded.verify_password("pw old"));
        // 改成數字主密碼之後就不是舊格式了
        loaded.set_password(&p, "4321").unwrap();
        assert!(!CredentialStore::load(&p).is_legacy());

        // 位數被改壞：當舊格式，不會打到奇怪的位數就送出
        let phc = hash(b"1234").unwrap();
        std::fs::write(&p, format!(r#"{{"password": "{phc}", "digits": 99}}"#)).unwrap();
        let loaded = CredentialStore::load(&p);
        assert!(loaded.is_legacy() && loaded.verify_password("1234"));
    }

    #[test]
    fn same_password_gets_different_salt() {
        let a = hash(b"same").unwrap();
        let b = hash(b"same").unwrap();
        assert_ne!(a, b);
        assert!(a.starts_with("$argon2id$v=19$m=19456,t=2,p=1$"), "{a}");
    }

    #[test]
    fn failed_save_keeps_old_state() {
        let dir = paths::test_dir("credential-fail");
        let p = dir.join("is-a-dir");
        std::fs::create_dir(&p).unwrap();
        let mut s = CredentialStore::default();
        assert!(s.set_password(&p, "1234").is_err());
        assert!(!s.is_configured());
    }

    #[test]
    fn missing_or_corrupt_file_is_unconfigured() {
        let dir = paths::test_dir("credential-bad");
        let p = dir.join("credential.json");
        assert!(!CredentialStore::load(&p).is_configured());
        for bad in [&b"{"[..], b"", b"null", br#"{"password": 5}"#, br#"{"password": "not a phc string"}"#] {
            std::fs::write(&p, bad).unwrap();
            assert!(!CredentialStore::load(&p).is_configured());
        }
    }
}
