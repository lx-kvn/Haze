# Haze — 給 Claude 的工作守則

## 專案是什麼

Haze 是一個 Windows 桌面工具：按快捷鍵就把目前焦點中的視窗鎖起來（霧化或純色遮罩），要用主密碼或 Windows Hello 才能解開。

- **設計方向：這個專案的目的之一是學習 Apple 的設計。** 做任何介面、動畫、互動之前，先載入 `apple-design` skill，照它的原則做：即時回饋、彈簧動畫、可以中途打斷、材質與層次、字體細節。Haze 自己的視窗不用系統標題列，見 ADR-0009。
- 技術：Rust + `windows` crate + Slint（fluent 樣式、固定用 CPU 繪圖），見 ADR-0007
- 本機 Rust 是 1.93，`Cargo.toml` 要寫 `rust-version = "1.93"`（edition 2024），讓 cargo 自動挑相容的套件版本。不要擅自更新使用者電腦上的 Rust。
- 領域詞彙：`CONTEXT.md`，用詞以這份為準
- 設計決策：`docs/adr/`
- 技術驗證：`experiments/`

## 資料夾

- `D:\Github\Haze_專案\Haze`：專案本體，有 Git 追蹤。
- `D:\Github\Haze_專案`（上一層）：放雜物和暫存素材，不進 Git，不要把專案檔案放到那裡。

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

## 分支規則

- 預設直接在 `main` 上工作。
- 如果開了分支，做完就要合併回 `main` 並刪掉該分支。不要留下開著、沒合併的分支。
- 結束一段工作前，先用 `git branch` 確認除了 `main` 之外沒有殘留的分支。
