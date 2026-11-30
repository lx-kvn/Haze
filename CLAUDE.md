# Haze — 給 Claude 的工作守則

## 專案是什麼

Haze 是一個 Windows 桌面工具：按快捷鍵就把目前焦點中的視窗鎖起來（霧化或純色遮罩），要用主密碼或 Windows Hello 才能解開。

- 領域詞彙：`CONTEXT.md`，用詞以這份為準
- 設計決策：`docs/adr/`
- 技術驗證：`experiments/`

## 資料夾

- `D:\Github\Haze_專案\Haze`：專案本體，有 Git 追蹤。
- `D:\Github\Haze_專案`（上一層）：放雜物和暫存素材，不進 Git，不要把專案檔案放到那裡。

## Commit 規則

- 不用每次問，可以自己 commit。
- 改得越頻繁，就要越常 commit。每完成一個有意義的小段落就 commit 一次，例如一份 ADR、一個實驗、一個功能、一次修正，不要累積一大包再一次 commit。
- commit 訊息用繁體中文，第一行寫「做了什麼」。

## 分支規則

- 預設直接在 `main` 上工作。
- 如果開了分支，做完就要合併回 `main` 並刪掉該分支。不要留下開著、沒合併的分支。
- 結束一段工作前，先用 `git branch` 確認除了 `main` 之外沒有殘留的分支。
