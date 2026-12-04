# CLAUDE.md

This file provides guidance to Claude Code (claude.ai/code) when working with code in this repository.

# Haze — 給 Claude 的工作守則

## 專案是什麼

Haze 是一個 Windows 桌面工具：按快捷鍵就把目前焦點中的視窗鎖起來（霧化或純色遮罩），要用主密碼或 Windows Hello 才能解開。

- **設計方向：這個專案的目的之一是學習 Apple 的設計。** 做任何介面、動畫、互動之前，先載入 `apple-design` skill，照它的原則做：即時回饋、彈簧動畫、可以中途打斷、材質與層次、字體細節。Haze 自己的視窗不用系統標題列，見 ADR-0009。
- 技術：Rust + `windows` crate + Slint（fluent 樣式、固定用 CPU 繪圖），見 ADR-0007
- 本機 Rust 是 1.93，`Cargo.toml` 要寫 `rust-version = "1.93"`（edition 2024），讓 cargo 自動挑相容的套件版本。不要擅自更新使用者電腦上的 Rust。
- 領域詞彙：`CONTEXT.md`，用詞以這份為準
- 設計決策：`docs/adr/`
- 技術驗證：`experiments/`
- 第一版範圍、接下來要做的實驗：`docs/roadmap.md`

## 常用指令

先設 `CARGO_TARGET_DIR=D:/Github/Haze_專案/cargo-target-app`（見下面「編譯與實測正式程式」）。

| 要做什麼 | 指令 |
|---|---|
| 跑全部測試（跟 CI 一樣） | `cargo test --locked` |
| 只跑一個模組／一個測試 | `cargo test logic::throttle`、`cargo test <測試名稱的一部分>` |
| 編正式版 | `cargo build --release`（Haze 在跑時會失敗，要先結束） |
| 用測試資料夾開 Haze | `pwsh -File tools/run-test-haze.ps1`（`-Fresh` 重跑第一次設定） |
| 看各畫面各狀態 | `cargo run --profile preview --example gallery` |
| 打包 zip＋安裝檔 | `pwsh -File tools/build-release.ps1`（產物在 `dist/<版本>/`，流程見 `docs/release.md`；發版用 `release` skill） |

- CI（`.github/workflows/ci.yml`）只跑 `cargo test --locked`，會順便編 examples；沒有檢查排版或 clippy，既有程式也沒全部照 rustfmt 排，不要順手整檔重排。
- 安裝檔腳本是 `installer/haze.iss`（Inno Setup 6）。ISCC 要從 PowerShell 叫，Git Bash 會把 `/Q`、`/D...` 參數改壞。

## 架構大方向

細節在 `docs/architecture.md`（各模組對外約定、執行緒模型、上鎖／解鎖流程），實際簽名以程式碼為準。

- **分層**：`logic/` 純邏輯、不呼叫 Windows、全部要有單元測試；`win/` 跟 Windows 打交道；`ui/`＋`ui/*.slint` 是 Slint 視窗（`ui/app.slint` 只負責 import/export，`build.rs` 編譯它並打包翻譯、把圖示和版本資訊塞進 exe）；`gate.rs` 是驗證關卡（密碼、Hello、錯誤等待、忘記密碼）；`app.rs` 是狀態機，把全部接起來。
- **執行緒**：Slint 物件只能在主執行緒碰。隱身守衛（`win::stealth`）、聲音（`win::audio`）、系統訊息（`win::system`：快捷鍵、系統匣、深淺色）各有自己的執行緒，用 `slint::invoke_from_event_loop` 回主執行緒。
- **鎖的原理**：上鎖不是蓋一層在真視窗上，而是拍下真視窗畫面、開一個「替身」視窗（`ui/standin.rs`）放在原位，再把真視窗藏起來（先變全透明再隱藏，守衛盯著它和它跳出的對話框，被叫出來就藏回去）並靜音。解鎖時在背景把真視窗放回原位（`win/lock.rs`、`win/placement.rs` 守位置），完成後替身才淡出。
- **當機還原**：每次上鎖／解鎖都馬上把鎖定清單存檔（`logic/lock_store.rs`）；啟動時 `lock::recover_after_crash` 把上次沒解開的視窗放回來，不重新上鎖（ADR-0012）。
- **單一執行個體與安裝程式**：`win/instance.rs` 的互斥鎖和具名事件（請 Haze 結束、取消結束）名稱要跟 `installer/haze.iss` 一致；安裝程式等 Haze 結束時會邊等邊處理自己的視窗訊息，Haze 搶前景前會先確認前景視窗有回應（`window_info::force_foreground`），兩邊都改過才不會卡死（`docs/release.md`）。
- **翻譯**：原文是繁體中文，其他語言在 `translations/<語言>/LC_MESSAGES/haze.po`，編譯時打包；Rust 端用 `src/i18n.rs` 查同一份。

## 怎麼跟使用者合作

- 使用者偏好**先做小實驗親眼看結果**，再做決定。遇到「做不做得到」「哪個比較好」的問題，優先提議做實驗，不要只憑印象回答。
- 憑經驗估的數字要講明是估的；實測推翻了先前說法時，要主動更正，例如實驗 03 證明 WPF 記憶體比先前估的高。
- 使用者會注意細節，例如截圖裡的字變糊。對畫面品質的回饋要認真查原因，不要直接帶過。
- 回覆用繁體中文、口語。

## 實驗守則

- 每個實驗一個資料夾 `experiments/NN-簡短名稱/`，裡面要有 `README.md`：日期、環境、怎麼跑、結果表格、發現、沒驗證到的部分。
- 量測結果、截圖放在該實驗的 `results/`；編譯產物（`target/`、`bin/`、`obj/`、`out/`）不進 Git。
- `.gitignore` 的 `bin/` 會排除**任何位置**叫 `bin` 的資料夾，連 Rust 的 `src/bin/` 也會被擋掉，程式碼就不會進 commit。多個執行檔請把原始碼放在 `src/` 底下，再用 `Cargo.toml` 的 `[[bin]] path` 指過去（例如實驗 07）。commit 後要用 `git show --stat` 確認程式碼真的有進去。
- **不要動使用者正在用的程式。** 實驗要自己開測試視窗、測試程式。教訓：實驗 01 開記事本測試時，Win11 記事本把檔案開成既有視窗的新分頁，結果藏起來的是使用者原本的記事本視窗。真的需要拿使用者的程式（Chrome、LINE 等）實測時，先問過再做。
- 需要真人操作的步驟（例如 Windows Hello 驗證視窗）要先請使用者在旁邊配合。
- **這台電腦跑著 MyDockFinder（仿 Mac 的 Dock 工具），會把「藏起來再顯示」和新出現的視窗搬到螢幕正中央**（2026-12-02 確認，之前誤認為 PowerToys）。位置類的實測遇到怪現象，先看 `Dock_64`、`Dockmod` 有沒有在跑；要對照時請使用者自己關掉。
- **截圖不能拍到使用者的私人資訊**，例如分頁標題裡的帳號。要放進 Git 的截圖只拍實驗自己的視窗，背景圖用程式產生。
- Windows PowerShell 5.1 讀 UTF-8 腳本需要 BOM；PowerShell 7（`pwsh`）不需要。
- 量用顯示卡繪圖的效能時，留意使用者可能同時在跑吃顯示卡的程式，數字要註明當時狀況。

## 編譯與實測正式程式

- 編譯一律設 `CARGO_TARGET_DIR=D:/Github/Haze_專案/cargo-target-app`（正式程式共用，相依套件已經編好；實驗用的是 `cargo-target-exp`）。
- Haze 在跑的時候 `cargo build --release` 會失敗（exe 被佔用），要先結束 Haze。
- 程式是 library（`src/lib.rs`）加很薄的進入點（`src/main.rs`）；examples 用 `use haze::...`，不要用 `#[path]` 把原始碼抄進去。
- **實測一律用測試資料夾**：`pwsh -File tools/run-test-haze.ps1`，資料放在 `D:\Github\Haze_專案\haze-test-data`，不碰使用者真正的 `%APPDATA%\Haze`。`-Fresh` 清掉測試資料、重跑第一次設定。
- **第一次設定的「開機自動啟動」實測時要關掉**，不然會把測試版 exe 寫進 `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`（2026-12-01 發生過）。測完用 `reg query` 確認沒有 `Haze` 這個值。
- **看畫面用畫面控制台**：`cargo run --profile preview --example gallery`，按代號叫出各畫面各狀態（假資料、不鎖視窗）。**判斷順不順不能用除錯版**（除錯版叫出卡片掉到每秒 13 格，preview/release 140 格以上）。Claude 自己驗證畫面用 `--script` + `shot:`，只拍 Haze 自己的視窗，不去點使用者的桌面。正式程式不留遙控入口（避免後門），見 `docs/ui-design-2026-12-02.md`。
- **介面文字要包 `tr`／`@tr`，同時改 `translations/en/LC_MESSAGES/haze.po`**（ADR-0018），不然 `cargo test` 會失敗。
- **測試視窗用 `tools/test-window.ps1`**（A、B 兩個，假的機密內容，有「自己叫出來」「跳對話框」按鈕），不要拿使用者的程式。它是不懂螢幕縮放的舊式程式，剛好能測 DPI 問題。
- **需要拿使用者的程式實測時**（例如 Chrome，實驗 09）：先問過；請使用者開新視窗、只放公開網頁；不截那個程式的畫面、不讀標題，用 `tools/locked-state.ps1` 只讀看不看得見、透明度、位置大小；畫面正不正常靠使用者目視。
- 上鎖、解鎖時的位置大小會寫到測試資料夾的 `err.log`（`Haze：上鎖`／`Haze：解鎖`），追「解鎖後視窗變小」用。
- 紀錄檔（ADR-0021）：`<資料夾>\Haze\logs\haze.log`，錯誤和資訊一直記，上鎖／解鎖這類要在設定頁打開「詳細紀錄」才寫進檔案（`err.log` 照樣全都有）。寫新的紀錄用 `crate::log_error!`／`log_info!`／`log_detail!`，不要直接 `eprintln!`；透露使用者在做什麼的一律用 `log_detail!`，不記視窗標題。
- 強制結束 Haze 就能測當機還原（ADR-0012）：重開後鎖住的視窗要自己回來、不重新上鎖。

## 紀錄要跟著做，不要等收尾

- 每測完或改完一項，**當下**就更新紀錄（檢視文件、測試清單），跟那次改動一起 commit。使用者回報的測試結果也算一項。
- 「還沒做、還沒驗證」每份紀錄只留一節。有結果就改那一節（刪掉或改寫），不要在文件最下面一直追加、讓前面的總結過時。
- 決定（含「先不修」）、試過沒用的做法、踩到的坑都要寫。
- 暫存區裡之後還用得到的小工具收進 `tools/`。
- 回報「做完了」之前，先打開「還沒做、還沒驗證」那一節對一次。

## 資料夾

- `D:\Github\Haze_專案\Haze`：專案本體，有 Git 追蹤。
- `D:\Github\Haze_專案`（上一層）：放雜物和暫存素材，不進 Git，不要把專案檔案放到那裡。編譯產物（`cargo-target-app`、`cargo-target-exp`）和實測資料（`haze-test-data`）也在這裡。
- `tools/`：實測用的小工具（測試視窗、監看被鎖視窗的狀態、用測試資料夾開 Haze、`watch-process.ps1` 記某個程式的記憶體和資源用量）。
- 追「開久了會不會越用越多」：`examples/stress_cycle.rs` 反覆上鎖解鎖測試視窗，配 `tools/watch-process.ps1` 量（實驗 10）。
- 一次鎖很多個再全部解開：`tools/test-windows-many.ps1 -Count N` 開 N 個測試視窗，`examples/stress_many.rs` 跑（實驗 11）。

## Commit 規則

- 不用每次問，可以自己 commit。
- 改得越頻繁，就要越常 commit。每完成一個有意義的小段落就 commit 一次，例如一份 ADR、一個實驗、一個功能、一次修正，不要累積一大包再一次 commit。
- commit 訊息照 [Conventional Commits](https://www.conventionalcommits.org/) 規範：開頭的類型關鍵字維持英文（業界通用、工具也認得），描述用繁體中文。

  ```
  <類型>(<範圍，可省略>): <一句話描述>

  <內文，可省略：為什麼要改、改了什麼>
  ```

  | 類型 | 用在 |
  |---|---|
  | `feat` | 新功能 |
  | `fix` | 修 bug |
  | `docs` | 只改文件（含 ADR、CONTEXT.md） |
  | `refactor` | 重構，不改行為 |
  | `perf` | 效能改善 |
  | `test` | 測試 |
  | `build` | 建置設定、相依套件 |
  | `ci` | 自動化流程 |
  | `chore` | 雜事（.gitignore、設定檔等） |
  | `exp` | 本專案自訂：`experiments/` 裡的技術驗證 |

  範例：`docs(adr): 新增 ADR-0004 多視窗鎖定與全部解鎖`、`feat(veil): 實作霧化遮罩`
- 有破壞性變更時，類型後面加 `!`，例如 `feat!: ...`。

## Push 之後等自動測試（使用者 2026-12-04 要求）

- 每次 push 完，在背景等 GitHub 的自動測試（`.github/workflows/ci.yml`）跑完：`gh run list --limit 1` 找到這次的 run，再 `gh run watch <id> --exit-status` 放背景跑，不要自己一直去查。
- **通過就不用特別報告**，頂多一句帶過；**失敗才報**：哪個測試、錯誤訊息重點、可能原因，問要不要修。
- 只改文件、實驗、skill 的 push 不會觸發測試（`paths-ignore`），這時沒東西要等，push 完說一聲「這次只有文件，不會跑測試」就好。

## 分支規則

- 預設直接在 `main` 上工作。
- 如果開了分支，做完就要合併回 `main` 並刪掉該分支。不要留下開著、沒合併的分支。
- 結束一段工作前，先用 `git branch` 確認除了 `main` 之外沒有殘留的分支。
