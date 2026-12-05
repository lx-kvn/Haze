---
name: release
description: 發布 Haze 新版本到 GitHub Release：決定版本號、改 Cargo.toml、更新 README 截圖、等 CI 測試、打標籤讓 GitHub 打包並建草稿、驗證來源證明、冒煙測試、寫雙語發布說明、發布。使用者說「發新版」「出 release」「打包上傳」時用。
---

# 發布 Haze 新版本

背景和理由在 `docs/release.md`、ADR-0019、ADR-0020。這份只寫步驟。每一步做完再做下一步，失敗就停下來跟使用者說。

## 0. 先確認

- 在 `main`、工作區乾淨（`git status`），已經 `git pull`。
- `gh api user --jq .login` 要是 `lx-kvn`（`gh auth status` 顯示舊名字 `Lai-xuan` 是正常的，帳號改過名）。
- Inno Setup 6 在 `C:\Program Files (x86)\Inno Setup 6\ISCC.exe`（只有本機自己試打包才需要，正式發布在 GitHub 上打包）。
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

## 3. 推上去、等 CI 測試

- `git push`。`.github/workflows/ci.yml` 會跑 `cargo test`。
- 等它綠燈：`gh run list --workflow ci.yml --limit 1`；紅燈就 `gh run view <id> --log-failed` 看原因，修好再推。

## 4. 打標籤：GitHub 打包、建草稿 Release

- 標籤要跟 `Cargo.toml` 的版本一致，不一致 CI 會失敗：
  ```
  git tag -a v<版本> -m "Haze <版本>"
  git push origin v<版本>
  ```
- `.github/workflows/release.yml` 會用同一支 `tools/build-release.ps1` 打包、附建置來源證明、建**草稿** Release（只有自己看得到）。
  等它跑完（第一次約 15～20 分鐘，之後有快取會快一些）：`gh run watch <id> --exit-status`，用背景執行。
- 下載草稿裡的檔案，驗證來源證明：
  ```
  gh release download v<版本> --dir dist/ci-<版本>
  gh attestation verify dist/ci-<版本>/Haze-<版本>-setup-x64.exe --repo lx-kvn/Haze
  ```
- **發布的檔案一律用 CI 打包的**（有來源證明）。本機的 `tools/build-release.ps1` 只用來在打標籤前自己先試（`CARGO_TARGET_DIR` 設成 `D:/Github/Haze_專案/cargo-target-dist`）。
- 打了標籤才發現問題：刪掉草稿和標籤，修好再打一次。**已經發布的版本不能重打標籤**，改發下一個版本號。
  ```
  gh release delete v<版本> --cleanup-tag --yes
  git tag -d v<版本>
  ```

## 5. 冒煙測試（用 `dist/ci-<版本>/` 的檔案）

- **Haze 在跑時安裝檔要拒絕**（使用者平常開著 Haze 就能測）：
  ```
  Start-Process dist\ci-<版本>\Haze-<版本>-setup-x64.exe -ArgumentList '/VERYSILENT','/SUPPRESSMSGBOXES','/LOG=<暫存區>\setup.log' -Wait -PassThru
  ```
  **不顯示畫面時 Haze 的驗證視窗還是會跳出來**（安裝程式會請 Haze 結束），請使用者按取消。
  結束代碼要是 7、log 裡有「使用者在 Haze 的驗證視窗按了取消」（或舊版 Haze：「收不到結束請求」）、已安裝的檔案沒被動、使用者的 Haze 還在跑。
- **真的安裝、升級、解除安裝要請使用者自己做**（會用到真的 `%APPDATA%\Haze`、會跳 SmartScreen）。請使用者確認：
  1. 安裝後開始選單有 Haze，能開起來。
  2. 鎖一個測試視窗（`tools/test-window.ps1`）再解開。
  3. Haze 開著時從設定解除安裝：驗證視窗要跳到最前面；先按取消，要跳「重試／取消」的說明；再重試並驗證，Haze 全部解鎖結束後解除安裝繼續。會問要不要刪設定；開機自動啟動的登錄值（`reg query HKCU\Software\Microsoft\Windows\CurrentVersion\Run /v Haze`）要被清掉。
  4. 有上一版的話：舊版開著時直接裝新版，舊版要跳驗證後自己結束，設定要還在。
- 使用者說「設定按解除安裝沒反應」：先請對方把設定完全關掉重開，或用控制台 `appwiz.cpl`（2026-12-03 遇過，是設定卡住，見 docs/release.md）。

## 6. 發布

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

  Built by GitHub Actions from this repository. Verify with / 由 GitHub Actions 從這個倉庫編譯，可以這樣驗證：
  `gh attestation verify Haze-<版本>-setup-x64.exe --repo lx-kvn/Haze`

  > **Not code-signed.** Windows SmartScreen will warn you: click **More info → Run anyway**.
  > **沒有程式碼簽章**，Windows 會跳出警告：按**其他資訊 → 仍要執行**。

  ### Known issues / 已知問題
  - ...（從 docs/release.md、各檢視文件的「還沒做、還沒驗證」挑使用者會碰到的）
  ```
- 把草稿發出去。第 5 步的真機測試都通過就發正式版（`--latest`）；還沒測過、只是想先給人試，才把 `--latest` 換成 `--prerelease`（見 docs/release.md「版本號」）：
  ```
  gh release edit v<版本> --draft=false --latest --title "Haze <版本>" --notes-file <暫存區>/notes.md
  ```
- 確認：`gh release view v<版本> --json isDraft,assets --jq '.isDraft, .assets[].name'`：不是草稿、三個檔都在。

## 7. 收尾

- 更新 `docs/release.md` 的「還沒做、還沒驗證」，跟使用者回報的測試結果一起 commit。
- 跟使用者回報 Release 網址。

## 坑

- 標籤要用 `git tag -a ... -m ...`：這台電腦的 git 設定一律要帶說明的標籤，只打 `git tag v<版本>` 會失敗（`fatal: no tag message?`，2026-12-06）。
- `SHA256SUMS.txt` 是 Windows 換行，Git Bash 的 `sha256sum -c` 要先 `tr -d ''` 才讀得懂。

- `installer/haze.iss` [Code] 裡的 mutex 和兩個事件名字（`Haze-SingleInstance-…`、`Haze-RequestExit-…`、`Haze-ExitCancelled-…`）要跟 `src/win/instance.rs` 一樣，改一邊就要改另一邊。
- `installer/haze.iss` 的 `AppId` 永遠不能改，不然升級會變成裝兩份。
- **絕對不要**讓安裝程式或你自己強制關掉 Haze（`CloseApplications=no` 不能拿掉）。
- 草稿 Release 不算「最新版本」，README 的版本徽章要等真的發布才會更新。
- `.cargo/config.toml` 的 `crt-static` 改了編譯參數，換資料夾或第一次編會整個重編（約 5 分鐘）。
