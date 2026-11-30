# 實驗 05：視窗被叫回來時會不會閃一下

- 日期：2026-12-01
- 環境：Windows 11 Pro 10.0.26300，Rust 1.93，`windows` crate 0.62.2，`png` crate 0.18（存截圖用）
- 編譯：`cargo build --release`（target 資料夾共用 `D:\Github\Haze_專案\cargo-target-exp`）
- 量測：`pwsh -File run.ps1`（約 10 分鐘，跑的時候不要動滑鼠鍵盤）
  - 只跑一部分：`pwsh -File run.ps1 -Rounds 5 -Modes plain,offscreen -Methods shownormal_fg`

## 要回答的問題

Haze 用 `ShowWindow(SW_HIDE)` 把被鎖的視窗藏起來、原地放替身（ADR-0002）。可是被藏的視窗可能被**它自己的程式**叫回來，例如點右下角系統匣小圖示。Haze 要多快發現並藏回去？這中間畫面上到底會不會露出內容、露出幾格？

## 做了什麼

一個 exe 兩種角色：

- **target**（模擬被鎖的程式）：800×500 的洋紅色視窗，中間白色大字 SECRET，預設放在主螢幕正中間、置頂（避免被使用者其他視窗擋住、量不到）。收到指令就用下面其中一種方式把自己叫回來，並把呼叫前一刻的 QPC 時間印出來（QPC 跨行程是同一個時鐘）。watcher 行程消失它就自己結束，不會留下藏起來的視窗。
- **watcher**（模擬 Haze）：
  - 啟動 target、把它藏起來，用 `SetWinEventHook`（只盯 target 的 pid，`WINEVENT_OUTOFCONTEXT`）聽 `EVENT_OBJECT_SHOW`、`EVENT_SYSTEM_FOREGROUND`、`EVENT_OBJECT_LOCATIONCHANGE`，事件一來、視窗是可見的就立刻 `ShowWindow(SW_HIDE)`。**沒有輪詢。**
  - **畫面偵測**：另一條執行緒用 DXGI Desktop Duplication 抓 target 所在的螢幕。`AcquireNextFrame` 只有在桌面真的更新時才回來，等於每一個合成出來的畫面格都看得到。每格只把 target 內容區那一塊複製出來，用格點取樣（每 12 像素一點）檢查是不是洋紅，半透明的洋紅（淡入淡出動畫中）也算。畫面格時間用 `LastPresentTime`（也是 QPC）。
  - 背後墊一塊程式自己畫的灰色背景板，所以檢查的區域裡只有實驗自己的東西。
  - 把「有洋紅的畫面格」裁成 target 內容區存成 PNG（`results/frames/`），**不存整個螢幕**。
  - 程式設成 per-monitor DPI aware（V2），座標都是實體像素。

### 叫回方式（target 自己呼叫）

| 名稱 | 呼叫 |
|---|---|
| `show` | `ShowWindow(SW_SHOW)` |
| `restore` | `ShowWindow(SW_RESTORE)` |
| `shownormal_fg` | `ShowWindow(SW_SHOWNORMAL)` + `SetForegroundWindow`，最像點系統匣圖示 |
| `setwindowpos` | `SetWindowPos(SWP_SHOWWINDOW \| SWP_NOMOVE \| SWP_NOSIZE \| SWP_NOZORDER)` |

### 對策（watcher 上鎖時做的事）

| 名稱 | 做法 | 預期 |
|---|---|---|
| `plain` | 只藏起來，被叫回來時靠事件再藏 | 基準線 |
| `offscreen` | 先把視窗搬到所有螢幕範圍之外（`SetWindowPos`），而且 `SetWindowPlacement` 把 normal position 也改到外面，再藏 | 被叫回來時出現在螢幕外，看不到 |
| `transparent` | 跨行程加 `WS_EX_LAYERED`，`SetLayeredWindowAttributes` alpha=0，再藏 | 被叫回來時是全透明 |
| `offscreen_transparent` | 上面兩個一起 | 雙保險 |
| `cloak` | 跨行程 `DwmSetWindowAttribute(DWMWA_CLOAK)`，再藏 | 文件說只能 cloak 自己的視窗，預期失敗，記錄錯誤碼 |
| `notransition` | 跨行程 `DWMWA_TRANSITIONS_FORCEDISABLED`，關掉顯示／隱藏的系統動畫，再藏 | 如果露出主要來自淡入淡出動畫，這個可能有用；跨行程可能失敗 |

每個對策 × 每種叫回方式跑 N 輪（預設 20）。每輪都重新上鎖、等 400 ms 讓畫面穩定，叫回之後觀察 800 ms。

## 輸出

- `results/rounds.csv`：每一輪一行（對策、叫回方式、事件延遲、藏回完成時間、洋紅格數、第一個／最後一個洋紅畫面距離叫回幾 ms、所有事件的時間點、上鎖操作的錯誤碼等）
- `results/summary.md`：統計表（中位數、最大值、露出次數／總次數）和各對策上鎖的操作結果
- `results/run.log`：整個執行過程的輸出
- `results/frames/`：抓到的露出畫面（最多 30 張，每輪最多 4 張）（只有 target 內容區），檔名帶距離叫回的毫秒數；`reference_1.png` 是 target 正常顯示時的樣子，用來確認裁切位置正確


## 結果

當時狀況：主螢幕 2560×1440、約 144 Hz（DXGI 量到畫面間隔中位數 6.95 ms），10 分鐘抓了 65,361 格，Desktop Duplication 沒有斷過。使用者的電腦同時開著一般程式（含 PowerToys）。

### 各對策合計（4 種叫回方式 × 20 輪 = 80 輪）

| 對策 | 上鎖時的跨行程操作 | 露出次數 | 事件延遲 中位／最大 | 藏回完成 中位／最大 |
|---|---|---|---|---|
| plain（只靠事件再藏） | — | **13/80** | 53 / 127 ms | 82 / 181 ms |
| offscreen（先搬到螢幕外） | 成功 | 4/80 | 62 / 197 ms | 105 / 293 ms |
| **transparent（layered + alpha 0）** | **成功**，讀回 alpha=0 | **0/80** | 58 / 163 ms | 83 / 243 ms |
| **offscreen + transparent** | 成功 | **0/80** | 57 / 157 ms | 86 / 225 ms |
| cloak | **失敗**（`E_ACCESSDENIED`，不能 cloak 別人的視窗） | 10/80 | 59 / 152 ms | 87 / 213 ms |
| notransition（關掉系統淡入淡出） | 回報成功 | 15/80 | 57 / 163 ms | 92 / 192 ms |

- 「露出」= Desktop Duplication 抓到的畫面格裡，測試視窗那一塊出現洋紅色。每次露出最濃都是 **100%**，也就是完全看得到，不是淡淡一層。
- 時間都從「測試程式呼叫叫回 API 的前一刻」起算。
- 每種組合的細節（中位數、最大值、露出格數、漏格）在 `results/summary.md`，每一輪在 `results/rounds.csv`。

### 截圖

- `results/frames/reference_1.png`：測試視窗正常顯示的樣子。
- `results/frames/plain_show_r01_f2_+338.5ms.png`：plain 模式，叫回 338 ms 後抓到的畫面，**SECRET 字樣完整露出**。
- `results/frames/plain_restore_r13_*.png` 等：大部分露出的畫面只有洋紅底色、沒有字。這是因為視窗剛出現時，測試程式還沒重畫內容；真實程式不一定這樣（見發現）。

## 發現

- **光靠「發現再藏回去」擋不住**：系統通知（`EVENT_OBJECT_SHOW`）大約 50～100 ms 才到，加上藏回去本身又要 20～80 ms（跨行程的 `ShowWindow` 要等對方程式處理）。這段時間裡大約 **6 次有 1 次**，畫面上真的會露出完整不透明的視窗，最長看到過 20 格左右（約 140 ms）。
- **露出時可能看得到內容**：大部分露出的畫面是視窗還沒重畫的底色，但有一次完整露出 SECRET 字樣。Chrome 這類程式通常會保留上一次畫好的畫面，露出的就是真內容。所以不能指望「對方來不及畫」。
- **最有效的是讓真視窗變全透明**：上鎖時從 Haze 這邊對目標視窗加 `WS_EX_LAYERED`，並把不透明度設成 0，跨行程可以成功。之後就算被叫回來，320 輪裡也沒有任何一格露出。視窗還是會被叫回來，所以 Haze 照樣要聽事件把它藏回去，但這段時間它是看不見的。
- **搬到螢幕外不夠**：80 輪裡還是露出 4 次，叫回方式是 `SW_RESTORE` 和 `SetWindowPos`。視窗被搬回了螢幕內，可能是 Windows 會把跑出螢幕的視窗拉回來，也可能是這台電腦上的視窗工具做的，沒查清楚是哪一個。
- **cloak 跨行程不行**：`DwmSetWindowAttribute(DWMWA_CLOAK)` 只能用在自己的視窗，回 `E_ACCESSDENIED`。
- **關掉系統淡入淡出沒用**：設定回報成功，但露出次數跟 plain 差不多。所以露出不是因為動畫，是視窗真的在那段時間顯示了。
- **測試中途發現的事**：這台電腦上新出現的視窗會被搬到螢幕正中間（Windows 本身或 PowerToys，沒查清楚）。所以測試視窗預設就放在正中間，背景板也墊在那裡，確保截到的只有實驗自己的東西。
- 480 輪第一個收到的事件都是 `EVENT_OBJECT_SHOW`，「沒藏回去」都是 0。事件本身很可靠，只是不夠快。

## 建議 Haze 怎麼做

1. 上鎖時：先拍畫面 → 對真視窗加 `WS_EX_LAYERED` 並把不透明度設 0 → 再 `SW_HIDE`。也可以順便搬到螢幕外，多一層保險。
2. 上鎖期間照樣用 `SetWinEventHook(EVENT_OBJECT_SHOW)` 盯著，被叫回來就再藏。
3. 解鎖時：先 `SW_SHOW`，再把不透明度和延伸樣式還原成上鎖前的值（上鎖前要記下原本有沒有 `WS_EX_LAYERED`、原本的不透明度）。
4. 鎖定清單（ADR-0012）要多記「原本的延伸樣式和不透明度」，當機重開還原時也要還原，不然視窗會永遠是透明的。

## 沒驗證到

- **只測了實驗自己的測試視窗**（GDI 畫的簡單視窗）。真實程式要使用者同意後再測，例如 Chrome、LINE 的系統匣圖示。最大的未知是：對用 DirectComposition 或顯示卡直接畫的程式（Chrome、Edge、UWP、WinUI）加 `WS_EX_LAYERED`，會不會畫面壞掉、解鎖後能不能完全恢復。也可能有程式自己會把延伸樣式改回去。
- target 是置頂視窗，這是為了不被其他視窗擋住、量得準。一般程式不是置頂，z-order 的行為可能略有差異。
- 只看主螢幕。螢幕旋轉、多螢幕不同縮放比例、HDR 都沒測。
- Desktop Duplication 看到的是 DWM 合成出來的畫面，還沒算到螢幕面板本身的顯示延遲。偵測執行緒來不及時會漏格，`summary.md` 的「漏格」欄有標，總共 14 輪。
- 系統管理員權限的視窗沒測，系統會擋掉跨行程操作。
- 為什麼搬到螢幕外的視窗會被搬回來，沒查清楚。
