//! 主密碼（ADR-0003、0011）
//!
//! 只存 Argon2id（argon2 crate 預設參數：m=19 MiB、t=2、p=1）加隨機鹽的雜湊，用 PHC 字串格式，
//! 參數和鹽都在字串裡，以後要調參數，舊的雜湊照樣驗得過。不存原文。
//!
//! 2026-12-01 拿掉救援碼（ADR-0011 改版）：忘記密碼改用 Windows Hello 或 Windows 帳號密碼確認本人。
//! 舊版存檔裡的 `recovery` 欄位讀的時候直接忽略。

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
}

impl CredentialStore {
    /// 讀不到或壞掉時回傳「還沒設定」。
    /// （ADR-0001：能改壞或刪掉這個檔案的人，本來就在防護範圍之外。）
    pub fn load(path: &Path) -> Self {
        std::fs::read(path)
            .ok()
            .and_then(|b| serde_json::from_slice::<CredentialStore>(&b).ok())
            .filter(|s| s.password.as_deref().is_some_and(|h| PasswordHash::new(h).is_ok()))
            .unwrap_or_default()
    }

    pub fn is_configured(&self) -> bool {
        self.password.is_some()
    }

    /// 設定（或重設）主密碼並存檔。
    ///
    /// 存檔失敗時記憶體裡的狀態不變，避免「畫面說設好了、重開卻還是舊密碼」。
    /// 空密碼要不要擋是 UI 的事，這裡不擋。
    pub fn set_password(&mut self, path: &Path, password: &str) -> io::Result<()> {
        let next = CredentialStore { password: Some(hash(normalize_width(password).as_bytes())?) };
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
        store.set_password(&path, "ａｂｃ１２３！").unwrap();
        assert!(store.verify_password("abc123!"));
        assert!(store.verify_password("ａｂｃ１２３！"));
        assert!(!store.verify_password("abc124!"));
        assert_eq!(normalize_width("中文　ａ"), "中文 a");
    }

    #[test]
    fn unconfigured_rejects_everything() {
        let s = CredentialStore::default();
        assert!(!s.is_configured());
        assert!(!s.verify_password(""));
        assert!(!s.verify_password("x"));
    }

    // argon2 在 debug 版一次要算一兩秒，所以把相關檢查集中在少數幾個測試裡。
    #[test]
    fn set_and_verify_password() {
        let dir = paths::test_dir("credential");
        let p = dir.join("credential.json");
        let mut s = CredentialStore::default();
        s.set_password(&p, "correct horse 電池").unwrap();
        assert!(s.is_configured());

        assert!(s.verify_password("correct horse 電池"));
        assert!(!s.verify_password("correct horse 電池 "));
        assert!(!s.verify_password("Correct horse 電池"));
        assert!(!s.verify_password(""));

        // 存檔不含原文
        let text = std::fs::read_to_string(&p).unwrap();
        assert!(!text.contains("correct horse"));
        assert!(text.contains("$argon2id$"));

        // 重開讀回來照樣驗得過
        let loaded = CredentialStore::load(&p);
        assert_eq!(loaded, s);
        assert!(loaded.verify_password("correct horse 電池"));
    }

    #[test]
    fn reset_invalidates_old_password() {
        let dir = paths::test_dir("credential-reset");
        let p = dir.join("credential.json");
        let mut s = CredentialStore::default();
        s.set_password(&p, "old").unwrap();
        s.set_password(&p, "new").unwrap();
        let loaded = CredentialStore::load(&p);
        assert!(!loaded.verify_password("old"));
        assert!(loaded.verify_password("new"));
    }

    #[test]
    fn old_file_with_recovery_field_still_loads() {
        let dir = paths::test_dir("credential-old");
        let p = dir.join("credential.json");
        let mut s = CredentialStore::default();
        s.set_password(&p, "pw").unwrap();
        let phc = s.password.clone().unwrap();
        let old = format!(r#"{{"password": "{phc}", "recovery": "$argon2id$whatever"}}"#);
        std::fs::write(&p, old).unwrap();
        let loaded = CredentialStore::load(&p);
        assert!(loaded.verify_password("pw"));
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
        assert!(s.set_password(&p, "pw").is_err());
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
