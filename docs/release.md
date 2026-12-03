# 發布流程

- 建立日期：2026-12-03
- 決定：ADR-0019（開源加贊助）、ADR-0020（打包方式）
- 要照步驟發一版時，用 skill `.claude/skills/release/SKILL.md`（叫 Claude「發新版」）。這份文件記的是「為什麼這樣做」和踩過的坑。

## 發出去的東西

每一版在 GitHub Release 放三個檔：

| 檔案 | 怎麼來的 |
|---|---|
| `Haze-<版本>-setup-x64.exe` | Inno Setup 6 編的安裝檔（`installer/haze.iss`） |
| `Haze-<版本>-portable-x64.zip` | `Haze.exe` ＋ `LICENSE.txt` |
| `SHA256SUMS.txt` | 上面兩個檔的 SHA-256 |

全部由 `pwsh -File tools/build-release.ps1` 產生，放在 `dist/<版本>/`（不進 Git）。腳本會：讀 `Cargo.toml` 的版本 → `cargo test --release` → `cargo build --release` → 確認 exe 沒依賴 `VCRUNTIME140.dll` → 打包 zip → 編安裝檔 → 算雜湊值。

## 重要的設定和理由

- **C 執行環境包進 exe**（`.cargo/config.toml` 的 `crt-static`）：不然沒裝 VC++ 可轉散發套件的電腦開不起來。這個設定改了編譯參數，第一次會整個重編。
- **安裝檔不要系統管理員權限**（`PrivilegesRequired=lowest`）：Haze 本來就用一般權限跑，開機自動啟動也寫在 HKCU。裝到 `%LOCALAPPDATA%\Programs\Haze`。
- **安裝／解除安裝絕對不能強制關掉 Haze**（`CloseApplications=no`，用 `AppMutex` 偵測）：
  被鎖的視窗要等 Haze 重開才會還原（ADR-0012），解除安裝後 Haze 不會再開，那些視窗就永遠藏著。
  `AppMutex` 的名字要跟 `src/win/instance.rs` 的 `MUTEX_NAME` 一樣，**改了其中一邊要一起改**。
- **解除安裝時**：只在 `HKCU\...\Run` 的 `Haze` 指向這次安裝的位置時才刪（免得刪到免安裝版的）；`%APPDATA%\Haze` 用問的，預設不刪。
- **安裝檔介面只有英文**：Inno Setup 6 內建的語言沒有繁體中文（`Languages\` 裡沒有），非官方翻譯要另外下載，還沒做。
- **AppId 固定**（`{8B3F6C1E-...}`）：升級和解除安裝靠它認出同一個程式，不能改。

## 沒有簽章

- 沒有程式碼簽章，下載的人會看到 SmartScreen「Windows 已保護您的電腦」，要按「其他資訊 → 仍要執行」。README 有寫。
- 用什麼打包都一樣會跳，跟打包工具無關；下載的人多了，SmartScreen 的信譽會慢慢累積，警告可能變少（沒保證）。
- 之後的路：上架 Microsoft Store（微軟幫簽，ADR-0019），或買憑證／Azure Trusted Signing（要錢，個人在台灣能不能申請還沒查）。

## 版本號

- 照 [語意化版本](https://semver.org/lang/zh-TW/)：`0.x.y` 代表還在早期，可能有大改。
- 版本號只寫在 `Cargo.toml` 一個地方，腳本和安裝檔都從那裡讀。
- Git tag 用 `v<版本>`，例如 `v0.1.0`。`0.x` 的版本在 GitHub 標成 Pre-release。

## 要不要加 CI（自動化流程）

評估（2026-12-03）：**倉庫公開之後再加**，私人期間先不加。

- 想加的有兩個：
  1. **每次推上去自動跑 `cargo test`**：抓到「介面文字忘了加英文翻譯」這種錯。
  2. **推 `v*` tag 時在 GitHub 的機器上打包並上傳 Release**，再加「建置來源證明」（`actions/attest-build-provenance`）：
     下載的人可以用 `gh attestation verify` 確認 exe 真的是從這個倉庫的程式碼編出來的。沒有簽章的情況下，這是少數不用花錢就能提高信任的方法。
- 私人期間先不加的原因：私人倉庫每月免費 2000 分鐘，Windows 機器算 2 倍；Haze 編一次大約 5～10 分鐘，
  而這個專案 commit 很頻繁（幾天就上百個），每次推都跑會很快用完。公開倉庫的 CI 不用錢。
- 現在先用 `tools/build-release.ps1` 在本機打包。

## v0.1.0 實測（2026-12-03）

- `cargo test --release` 170 個通過。
- exe 沒依賴 VCRUNTIME140.dll（腳本檢查）。
- **Haze 在跑時安裝檔會拒絕**：不顯示畫面安裝，結束代碼 1，log 寫「Setup has detected that Haze is currently running」，沒有裝任何東西，原本的 Haze 還在跑。

## 還沒做、還沒驗證

- 真的安裝、解除安裝一次（要使用者自己來，會用到真的 `%APPDATA%\Haze`）：開始選單捷徑、能開、解除安裝時問刪不刪設定、清掉開機自動啟動。
- 安裝檔在 Windows 10 上裝裝看。
- 從舊版升級到新版（等有第二版才能測）。
- 安裝檔的繁體中文介面。
- 贊助連結（`.github/FUNDING.yml`、README）：等使用者開好帳號。
