//! 主密碼、救援碼（ADR-0003、0011）
//!
//! 對外約定見 docs/architecture.md。
//!
//! 只存 Argon2id（argon2 crate 預設參數：m=19 MiB、t=2、p=1）加隨機鹽的雜湊，用 PHC 字串格式，
//! 參數和鹽都在字串裡，以後要調參數，舊的雜湊照樣驗得過。不存原文。

use std::io;
use std::path::Path;

use argon2::password_hash::{PasswordHash, PasswordHasher, PasswordVerifier, SaltString};
use argon2::Argon2;
use rand::Rng;
use rand::rngs::OsRng;
use serde::{Deserialize, Serialize};

use super::paths;

/// 救援碼字元集：大寫英文 + 數字，去掉容易看錯的 0/O、1/I/L。共 31 個字元。
const RECOVERY_ALPHABET: &[u8] = b"ABCDEFGHJKMNPQRSTUVWXYZ23456789";
const RECOVERY_GROUPS: usize = 4;
const RECOVERY_GROUP_LEN: usize = 4;
/// 16 個字元 × log2(31) ≈ 79 位元，用猜的不可能。
const RECOVERY_LEN: usize = RECOVERY_GROUPS * RECOVERY_GROUP_LEN;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CredentialStore {
    /// 主密碼的 PHC 雜湊字串
    password: Option<String>,
    /// 救援碼（正規化成大寫、無連字號後）的 PHC 雜湊字串
    recovery: Option<String>,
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

    /// 設定（或重設）主密碼，同時產生一組新的救援碼並存檔，回傳救援碼原文給使用者抄下。
    /// 舊的救援碼因此作廢（用過一次就作廢，ADR-0011）。
    ///
    /// 存檔失敗時記憶體裡的狀態不變，避免「畫面說設好了、重開卻還是舊密碼」。
    /// 空密碼要不要擋是 UI 的事，這裡不擋。
    pub fn set_password(&mut self, path: &Path, password: &str) -> io::Result<String> {
        let code = generate_recovery_code(&mut OsRng);
        let next = CredentialStore {
            password: Some(hash(normalize_width(password).as_bytes())?),
            recovery: Some(hash(normalize_recovery(&code).as_bytes())?),
        };
        let bytes = serde_json::to_vec_pretty(&next).map_err(io::Error::other)?;
        paths::write_atomic(path, &bytes)?;
        *self = next;
        Ok(code)
    }

    pub fn verify_password(&self, password: &str) -> bool {
        self.password.as_deref().is_some_and(|h| verify(h, normalize_width(password).as_bytes()))
    }

    /// 不分大小寫、忽略連字號和空白。長度或字元不對的直接回 false，不花時間算雜湊。
    pub fn verify_recovery(&self, code: &str) -> bool {
        let normalized = normalize_recovery(code);
        if normalized.len() != RECOVERY_LEN || !normalized.bytes().all(|b| RECOVERY_ALPHABET.contains(&b)) {
            return false;
        }
        self.recovery.as_deref().is_some_and(|h| verify(h, normalized.as_bytes()))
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

/// 產生 `XXXX-XXXX-XXXX-XXXX`。
fn generate_recovery_code<R: Rng + ?Sized>(rng: &mut R) -> String {
    let mut out = String::with_capacity(RECOVERY_LEN + RECOVERY_GROUPS - 1);
    for g in 0..RECOVERY_GROUPS {
        if g > 0 {
            out.push('-');
        }
        for _ in 0..RECOVERY_GROUP_LEN {
            // gen_range 是均勻分布，不會有取餘數的偏差
            out.push(RECOVERY_ALPHABET[rng.gen_range(0..RECOVERY_ALPHABET.len())] as char);
        }
    }
    out
}

/// 去掉連字號和各種空白，轉大寫。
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

fn normalize_recovery(code: &str) -> String {
    normalize_width(code)
        .chars()
        .filter(|c| *c != '-' && !c.is_whitespace())
        .flat_map(char::to_uppercase)
        .collect()
}

#[cfg(test)]
mod tests {
    #[test]
    fn full_width_password_matches_half_width() {
        let dir = super::paths::test_dir("credential-width");
        let path = dir.join("credential.json");
        let mut store = super::CredentialStore::default();
        store.set_password(&path, "ａｂｃ１２３！").unwrap();
        assert!(store.verify_password("abc123!"));
        assert!(store.verify_password("ａｂｃ１２３！"));
        assert!(!store.verify_password("abc124!"));
        assert_eq!(super::normalize_width("中文　ａ"), "中文 a");
    }

    use super::*;

    fn assert_code_format(code: &str) {
        assert_eq!(code.len(), 19, "{code}");
        for (i, c) in code.chars().enumerate() {
            if i % 5 == 4 {
                assert_eq!(c, '-', "{code}");
            } else {
                assert!(RECOVERY_ALPHABET.contains(&(c as u8)), "{code}");
            }
        }
    }

    #[test]
    fn alphabet_avoids_confusing_chars() {
        for bad in b"0O1IL" {
            assert!(!RECOVERY_ALPHABET.contains(bad));
        }
        assert!(RECOVERY_ALPHABET.iter().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit()));
        let mut sorted = RECOVERY_ALPHABET.to_vec();
        sorted.sort_unstable();
        sorted.dedup();
        assert_eq!(sorted.len(), RECOVERY_ALPHABET.len());
    }

    #[test]
    fn recovery_code_format_and_randomness() {
        let mut seen = std::collections::HashSet::new();
        let mut used = std::collections::HashSet::new();
        for _ in 0..500 {
            let code = generate_recovery_code(&mut OsRng);
            assert_code_format(&code);
            used.extend(code.bytes().filter(|&b| b != b'-'));
            assert!(seen.insert(code));
        }
        // 500 組 × 16 字元，31 個字元都該出現過
        assert_eq!(used.len(), RECOVERY_ALPHABET.len());
    }

    #[test]
    fn normalize() {
        assert_eq!(normalize_recovery("hz7k-2mqp 9xwd\t4trb\n"), "HZ7K2MQP9XWD4TRB");
        assert_eq!(normalize_recovery(" - - "), "");
        // 全形也轉成半形：開著全形打救援碼一樣要能用
        assert_eq!(normalize_recovery("ｈｚ７ｋ－２ｍｑｐ"), "HZ7K2MQP");
    }

    #[test]
    fn unconfigured_rejects_everything() {
        let s = CredentialStore::default();
        assert!(!s.is_configured());
        assert!(!s.verify_password(""));
        assert!(!s.verify_password("x"));
        assert!(!s.verify_recovery("ABCD-EFGH-JKMN-PQRS"));
    }

    // argon2 在 debug 版一次要算一兩秒，所以把相關檢查集中在少數幾個測試裡。
    #[test]
    fn set_and_verify_password_and_recovery() {
        let dir = paths::test_dir("credential");
        let p = dir.join("credential.json");
        let mut s = CredentialStore::default();
        let code = s.set_password(&p, "correct horse 電池").unwrap();
        assert_code_format(&code);
        assert!(s.is_configured());

        assert!(s.verify_password("correct horse 電池"));
        assert!(!s.verify_password("correct horse 電池 "));
        assert!(!s.verify_password("Correct horse 電池"));
        assert!(!s.verify_password(""));

        assert!(s.verify_recovery(&code));
        assert!(s.verify_recovery(&code.to_lowercase()));
        assert!(s.verify_recovery(&format!("  {}  ", code.replace('-', " "))));
        assert!(s.verify_recovery(&code.replace('-', "")));
        // 格式不對的不用算雜湊
        assert!(!s.verify_recovery(&code[..18]));
        assert!(!s.verify_recovery(&format!("{code}A")));
        assert!(!s.verify_recovery("0000-OOOO-1111-IIII"));
        assert!(!s.verify_recovery(""));
        // 密碼和救援碼不能互換
        assert!(!s.verify_password(&code));
        assert!(!s.verify_recovery("correct horse 電池"));

        // 存檔不含原文
        let text = std::fs::read_to_string(&p).unwrap();
        assert!(!text.contains("correct horse"));
        assert!(!text.contains(&code));
        assert!(!text.contains(&normalize_recovery(&code)));
        assert!(text.contains("$argon2id$"));

        // 重開讀回來照樣驗得過
        let loaded = CredentialStore::load(&p);
        assert_eq!(loaded, s);
        assert!(loaded.verify_password("correct horse 電池"));
    }

    #[test]
    fn reset_invalidates_old_password_and_code() {
        let dir = paths::test_dir("credential-reset");
        let p = dir.join("credential.json");
        let mut s = CredentialStore::default();
        let old_code = s.set_password(&p, "old").unwrap();
        let new_code = s.set_password(&p, "new").unwrap();
        assert_ne!(old_code, new_code);
        let loaded = CredentialStore::load(&p);
        assert!(!loaded.verify_password("old"));
        assert!(loaded.verify_password("new"));
        assert!(!loaded.verify_recovery(&old_code));
        assert!(loaded.verify_recovery(&new_code));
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
        for bad in [
            &b"{"[..],
            b"",
            b"null",
            br#"{"password": 5}"#,
            br#"{"password": "not a phc string", "recovery": null}"#,
        ] {
            std::fs::write(&p, bad).unwrap();
            assert!(!CredentialStore::load(&p).is_configured());
        }
    }
}
