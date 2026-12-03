---
name: release
description: 發布 Haze 新版本到 GitHub Release：決定版本號、改 Cargo.toml、更新 README 截圖、打包安裝檔和免安裝 zip、冒煙測試、寫雙語發布說明、建立 Release。使用者說「發新版」「出 release」「打包上傳」時用。
---

# 發布 Haze 新版本

背景和理由在 `docs/release.md`、ADR-0019、ADR-0020。這份只寫步驟。每一步做完再做下一步，失敗就停下來跟使用者說。

## 0. 先確認

- 在 `main`、工作區乾淨（`git status`），已經 `git pull`。
- `gh api user --jq .login` 要是 `lx-kvn`（`gh auth status` 顯示舊名字 `Lai-xuan` 是正常的，帳號改過名）。
- Inno Setup 6 在 `C:\Program Files (x86)\Inno Setup 6\ISCC.exe`。
- 發布用的編譯資料夾是 `D:/Github/Haze_專案/cargo-target-dist`，**不要用 `cargo-target-app`**：使用者平常會開著那裡的 Haze.exe，exe 被佔用就編不過，而且不能幫使用者關掉（關掉會讓鎖住的視窗藏著）。

## 1. 決定版本號

- 看上一版以來的 commit：`git log v<上一版>..HEAD --oneline`。
- 照語意化版本：只有修 bug → 第三位 +1；有新功能 → 第二位 +1；`0.x` 期間的破壞性變更也只動第二位。
- **跟使用者確認版本號**再往下做。

## 2. 改版本號、更新文件

- 改 `Cargo.toml` 的 `version`（只有這裡要改，腳本和安裝檔都讀它）。
- 編一次讓 `Cargo.lock` 跟著更新。
- 介面有改的話，重拍 README 截圖：
  ```
  $env:CARGO_TARGET_DIR='D:/Github/Haze_專案/cargo-target-dist'
  cargo build --profile preview --example gallery
  <dist>/preview/examples/gallery.exe --shots <暫存區>/shots --script "S1,card,wait,wait,shot:a1,scheme,wait,wait,shot:a2,scheme,close-all,S2,wait,wait,shot:a3,close-all,P1,wait,wait,shot:a4,close-all,lang,wait,S1,card,wait,wait,shot:b1,scheme,wait,wait,shot:b2,scheme,close-all,S2,wait,wait,shot:b3,close-all,P1,wait,wait,shot:b4,quit"
  ```
  起始語言跟著系統（這台是繁中），所以 `a*` 是繁中、`b*` 是英文；`a1`/`b1` 是系統目前的深淺色、`a2`/`b2` 是另一種。
  用 `python tools/trim-shot.py <輸入> docs/screenshots/<en|zh-TW>/<locked-dark|locked-light|solid|settings>.png` 裁邊、切圓角。**拍完一定要打開看**。
- README 兩份（`README.md`、`README.zh-TW.md`）功能列表要一起改，用詞照介面上的字（例如介面叫「模糊／Blurred」，不要寫成 Frosted）。
- commit：`chore(release): v<版本>`。

## 3. 打包

```
$env:CARGO_TARGET_DIR='D:/Github/Haze_專案/cargo-target-dist'
pwsh -NoProfile -File tools/build-release.ps1
```

腳本會跑測試、編譯、檢查 exe 沒依賴 VCRUNTIME140.dll、做 zip、編安裝檔、算 SHA256，產物在 `dist/<版本>/`。正式版開了整個程式的連結最佳化，要等幾分鐘，用背景執行。

## 4. 冒煙測試

- **Haze 在跑時安裝檔要拒絕**（使用者平常開著 Haze 就能測）：
  ```
  Start-Process dist\<版本>\Haze-<版本>-setup-x64.exe -ArgumentList '/VERYSILENT','/SUPPRESSMSGBOXES','/LOG=<暫存區>\setup.log' -Wait -PassThru
  ```
  **不顯示畫面時 Haze 的驗證視窗還是會跳出來**（安裝程式會請 Haze 結束），請使用者按取消。
  結束代碼要是 7、log 裡有「使用者在 Haze 的驗證視窗按了取消」（或舊版 Haze：「收不到結束請求」）、已安裝的檔案沒被動、使用者的 Haze 還在跑。
- **真的安裝、升級、解除安裝要請使用者自己做**（會用到真的 `%APPDATA%\Haze`、會跳 SmartScreen）。請使用者確認：
  1. 安裝後開始選單有 Haze，能開起來。
  2. 鎖一個測試視窗（`tools/test-window.ps1`）再解開。
  3. Haze 開著時從設定解除安裝：驗證視窗要跳到最前面；先按取消，要跳「重試／取消」的說明；再重試並驗證，Haze 全部解鎖結束後解除安裝繼續。會問要不要刪設定；開機自動啟動的登錄值（`reg query HKCU\Software\Microsoft\Windows\CurrentVersion\Run /v Haze`）要被清掉。
  4. 有上一版的話：裝著舊版、直接裝新版，設定要還在。

## 5. 發布

- `git push`。
- 發布說明中英並列，寫到暫存區的檔案。範本：

  ```markdown
  <一句話總結> / <一句中文>

  ### What's new / 新功能
  - ...
  ### Fixes / 修正
  - ...

  ### Downloads / 下載
  | File | |
  |---|---|
  | `Haze-<版本>-setup-x64.exe` | Installer, no admin rights needed / 安裝檔，不需要系統管理員權限 |
  | `Haze-<版本>-portable-x64.zip` | Portable, unzip and run / 免安裝版 |
  | `SHA256SUMS.txt` | Checksums / 雜湊值 |

  > **Not code-signed.** Windows SmartScreen will warn you: click **More info → Run anyway**.
  > **沒有程式碼簽章**，Windows 會跳出警告：按**其他資訊 → 仍要執行**。

  > Before uninstalling or upgrading, quit Haze from the tray menu. / 解除安裝或升級前，先從系統匣選單結束 Haze。

  ### Known issues / 已知問題
  - ...（從 docs/release.md、各檢視文件的「還沒做、還沒驗證」挑使用者會碰到的）
  ```
- 建立 Release。第 4 步的真機測試都通過就發正式版（`--latest`）；還沒測過、只是想先給人試，才把 `--latest` 換成 `--prerelease`（見 docs/release.md「版本號」）：
  ```
  gh release create v<版本> dist/<版本>/Haze-<版本>-setup-x64.exe dist/<版本>/Haze-<版本>-portable-x64.zip dist/<版本>/SHA256SUMS.txt --target main --latest --title "Haze <版本>" --notes-file <暫存區>/notes.md
  ```
- 確認：`gh release view v<版本> --json assets --jq '.assets[].name'` 三個檔都在。

## 6. 收尾

- 更新 `docs/release.md` 的「還沒做、還沒驗證」，跟使用者回報的測試結果一起 commit。
- 跟使用者回報 Release 網址。

## 坑

- `installer/haze.iss` [Code] 裡的 mutex 和兩個事件名字（`Haze-SingleInstance-…`、`Haze-RequestExit-…`、`Haze-ExitCancelled-…`）要跟 `src/win/instance.rs` 一樣，改一邊就要改另一邊。
- `installer/haze.iss` 的 `AppId` 永遠不能改，不然升級會變成裝兩份。
- **絕對不要**讓安裝程式或你自己強制關掉 Haze（`CloseApplications=no` 不能拿掉）。
- 倉庫還是私人的時候，README 的 Release、下載次數徽章會顯示錯誤，切成公開後就正常。
- `.cargo/config.toml` 的 `crt-static` 改了編譯參數，換資料夾或第一次編會整個重編（約 5 分鐘）。
