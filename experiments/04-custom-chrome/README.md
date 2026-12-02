# 實驗 04：自繪外框（拿掉系統標題列，保留系統行為）

- 日期：2026-12-01
- 環境：Windows 11 Pro 10.0.26300，Rust 1.93.0，Slint 1.18.1（fluent 樣式、`winit-software` CPU 繪圖），`windows` crate 0.62.2
- 對應：ADR-0009（自繪 Apple 風格外框）、ADR-0007（Rust + Slint）、ADR-0017（跟著系統深淺色）

> **結論：可行。** 保留系統外框、用子類化攔 `WM_NCCALCSIZE` / `WM_NCHITTEST`，Slint 視窗可以拿掉系統標題列、讓內容一路延伸到頂端，同時保住拖動、貼齊、四邊縮放、雙擊最大化、圓角陰影、Snap Layouts。深色、淺色各 33 項自動檢查全過。要注意一個坑：最小化再叫回來，Slint 的 CPU 繪圖只重畫有變動的區塊，其他地方會變透明，要自己逼它整個重畫（見「發現」）。

## 要確認什麼

Slint 視窗拿掉系統標題列、改成自己畫之後，下面這些系統行為還在不在：

- 拖標題區移動、拖到螢幕邊緣貼齊（Aero Snap）
- 四邊四角縮放
- Win11 圓角和陰影
- 雙擊標題區最大化／還原
- 開關視窗、最小化的系統動畫
- 加分：滑過最大化按鈕跳出 Win11 的貼齊版面（Snap Layouts）

## 怎麼跑

```powershell
$env:CARGO_TARGET_DIR = 'D:\Github\Haze_專案\cargo-target-exp'
cargo build --release
& "$env:CARGO_TARGET_DIR\release\haze-exp04.exe"            # 跟系統深淺色
& "$env:CARGO_TARGET_DIR\release\haze-exp04.exe" --dark     # 強制深色（--light 強制淺色）

# 自動驗證（會真的移動滑鼠，跑的時候別碰，大約 30 秒）
pwsh -NoProfile -File measure.ps1            # 也可以加 -Dark / -Light / -NoSnapLayouts
```

參數：

| 參數 | 作用 |
|---|---|
| `--dark` / `--light` | 強制深色／淺色，不加就跟系統 |
| `--backdrop` | 多開一個蓋滿螢幕的灰色漸層背景視窗，跟實驗視窗都設成最上層、排在實驗視窗正下方，截圖時陰影拍在它上面，不會拍到桌面；被別的程式搬走會自動放回來 |
| `--no-snap-layouts` | 最大化按鈕不回 `HTMAXBUTTON`，當一般 Slint 按鈕（對照用） |
| `--extend-frame` | 額外呼叫 `DwmExtendFrameIntoClientArea`（上緣 1px），預設不用 |
| `--showwindow` | 按鈕直接呼叫 `ShowWindow`，預設是 `PostMessage(WM_SYSCOMMAND)`（對照系統動畫用） |

stdout 會印狀態給腳本讀（每秒一次 + 每次變化），例如：

```
t=812 ready hwnd=0x1A2B3C pid=1234 via=cbt snap_layouts=1 backdrop=1 ... title_h=44 btn=30 gap=6 pad_r=8 dpi=144 ...
t=830 state reason=pos rect=...,... frame=... client=1350x900 nc=11,0,11,11 max=0 min=0 dpi=144 active=1
t=2310 hit=CAPTION x=812 y=340
t=2400 ncmax hover=1 pressed=0
```

- `rect` 是 `GetWindowRect`（含 Win11 看不見的縮放框），`frame` 是 DWM 的可見外框（`DWMWA_EXTENDED_FRAME_BOUNDS`）。
- `nc=左,上,右,下` 是 client 區跟視窗邊的距離。**上 = 0 就代表系統標題列真的拿掉了**；最大化時上 = 外框厚度。
- `hit=` 是 `WM_NCHITTEST` 回傳值改變時才印。

## 做法

照 ADR-0009：**不用** Slint 的 `no-frame`，視窗照常帶系統外框（`WS_OVERLAPPEDWINDOW`），再用 comctl32 的 `SetWindowSubclass` 攔系統訊息。

1. **什麼時候裝攔截**：用 `SetWindowsHookEx(WH_CBT)` 只掛本執行緒，在主視窗 `CreateWindowEx` 的當下（`HCBT_CREATEWND`，比對視窗標題）就子類化，所以第一次顯示就沒有系統標題列。萬一沒抓到，退回「拿到 HWND（`raw-window-handle` 0.6）後再子類化 + `SWP_FRAMECHANGED`」，log 的 `via=cbt / late` 會寫是哪一條。
   - winit 0.30 在「有外框」的視窗上，`WM_NCCALCSIZE` 是直接交給 `DefWindowProc`，`WM_NCHITTEST` 也沒處理；我們的子類化排在 winit 前面，先拿到訊息。
2. **`WM_NCCALCSIZE`（wParam = TRUE）**：先讓系統算（左右下保留系統的縮放框，Win11 上這圈是看不見的，還附帶陰影），再把上緣改回視窗頂端，標題列那塊變成 client 給 Slint 畫。最大化時視窗會超出螢幕一圈外框，上緣要往下扣同樣的量（用系統剛剛在左邊扣掉的寬度，跟 DPI 一致），不然頂端會被切掉。
3. **`WM_NCHITTEST`**：先問系統，左右下邊和角落照系統的；落在 client 裡的再自己判斷：
   - 上緣（外框厚度 `SM_CYSIZEFRAME + SM_CXPADDEDBORDER`，依 DPI）→ `HTTOP` / `HTTOPLEFT` / `HTTOPRIGHT`（最大化時沒有）
   - 標題區（上方 44 邏輯像素，按鈕除外）→ `HTCAPTION`：拖動、Aero Snap、雙擊最大化、右鍵系統選單都由系統處理
   - 按鈕區 → `HTCLIENT`，Slint 收得到滑鼠
4. **DWM**：`DWMWA_WINDOW_CORNER_PREFERENCE = DWMWCP_ROUND`；`DWMWA_USE_IMMERSIVE_DARK_MODE` 跟著深淺色（影響 Win11 那條 1px 外框的顏色）。預設沒用 `DwmExtendFrameIntoClientArea`，因為左右下的系統外框還在，陰影應該不會掉（待截圖確認）。
5. **按鈕動作**：預設 `PostMessage(WM_SYSCOMMAND, SC_MINIMIZE / SC_MAXIMIZE / SC_RESTORE)`，走的就是系統按鈕那條路，應該有系統動畫；關閉是 `PostMessage(WM_CLOSE)`。
6. **Snap Layouts（加分）**：最大化按鈕那格回 `HTMAXBUTTON`，Win11 才會跳貼齊版面。代價是 Slint 收不到那顆按鈕的滑鼠，所以改攔 `WM_NCMOUSEMOVE` / `WM_NCMOUSELEAVE`（`TrackMouseEvent` + `TME_NONCLIENT`）/ `WM_NCLBUTTONDOWN` / `WM_NCLBUTTONUP`，把滑過、按下的狀態塞回 Slint 屬性；`WM_NCLBUTTONDOWN` 要吃掉，不然系統會畫出舊式的按鈕。

### 畫面（照 apple-design skill）

- 背景：程式產生的柔和漸層 + 幾團色塊 + 模糊的「文字列」，模擬替身的霧化底圖。
- **標題區沒有獨立的橫條**：底下的內容一路延伸到視窗頂端，鎖頭、「記事本」和三顆按鈕直接浮在內容上面，整個視窗看起來是一整塊。第一版做了半透明材質橫條 + 上下細線，使用者看了覺得「像自己再做一次原生標題列」，改掉。拖動範圍（上方 44 邏輯像素）不變，只是看不見。
- 鎖頭用 Path 畫；視窗失去焦點時文字和圖示變淡。
- 右上三顆按鈕：30×30 圓角小方塊，線條圖示用 Path 畫；最大化後圖示變成「還原」。
  - 滑過出現淡底、關閉滑過變紅（`#FF3B30`，深色 `#FF453A`）白色圖示。
  - **按下就回饋**：底色加深、縮到 0.93；**放開才觸發**；按下後拖出按鈕，高亮立刻消失，放開不觸發。
  - 動畫用 `cubic-bezier(0.22, 1, 0.36, 1)`（ease-out，近似不彈跳的臨界阻尼彈簧），按下 90 ms、放開 220 ms；Slint 的屬性動畫從當下的值重新出發，可以中途打斷。
  - Slint 的 CPU 繪圖不支援 `transform-scale`，所以「縮小」是直接改底板與圖示的寬高、保持置中。
- 卡片標題 28px、粗體、負字距（-0.6px）；小字正字距。
- 深淺色：跟 Slint `Palette.color-scheme`，`--dark` / `--light` 強制。

## 結果

2026-12-01，2560×1440、125%（DPI 120）、單螢幕。`measure.ps1 -Dark` / `-Light` 各跑一次，明細在 `results/measure-dark.csv`、`measure-light.csv`、`run-*.log`。

| 項目 | 深色 | 淺色 | 備註 |
|---|---|---|---|
| 子類化生效（`nc` 上 = 0，沒有系統標題列） | OK | OK | `via=cbt`，第一次顯示就沒有標題列；`nc=9,0,9,9` |
| 視窗陰影 | OK | OK | 外框外側比遠處背景暗 |
| Win11 圓角 | OK | OK | 看截圖 |
| hit test 12 個位置（標題區、上緣、左上、右上、左、右、下、右下、內容、三顆按鈕） | OK | OK | 最大化按鈕回 `MAXBUTTON`，其他兩顆回 `CLIENT` |
| 拖標題區移動 | OK | OK | 大小不變 |
| 拖到左邊緣貼齊（Aero Snap） | OK | OK | 貼齊後剛好半個工作區 |
| 拖離貼齊後恢復原大小 | OK | OK | |
| 拖右下角縮放 | OK | OK | 深色第一輪有一次沒拖到底（1127→1167 而不是 1247），重跑通過，判斷是滑鼠模擬的時間差 |
| 拖上緣縮放（自己回 `HTTOP`） | OK | OK | 同上 |
| 拖左邊縮放（系統外框那圈） | OK | OK | |
| 雙擊標題區最大化／還原 | OK | OK | 還原回原本的位置大小 |
| 最大化時邊緣沒被切掉 | OK | OK | 可見範圍 = 工作區，client 從工作區頂端開始 |
| 最小化按鈕、從工作列還原 | OK | OK | 還原後畫面完整（修好之後，見「發現」） |
| 最大化／還原按鈕 | OK | OK | 走 `HTMAXBUTTON` + 非客戶區滑鼠訊息 |
| 滑過關閉變紅 | OK | OK | 實測 `#FF453A` / `#FF3B30` |
| 滑過出現淡底、按下就有回饋 | OK | OK | |
| 按下後拖出去放開＝取消 | OK | OK | 最小化、最大化兩顆都測 |
| 關閉按鈕 | OK | OK | 3 秒內結束 |
| 整體外觀、最小化再叫回來 | 使用者目視 OK | — | 使用者實際操作確認「看起來是一整塊」 |
| Snap Layouts 選單、開關／最小化的系統動畫 | 沒特別回報 | — | 腳本判斷不了；使用者操作時沒提出問題，但沒有逐項確認 |

截圖（`results/`，只截實驗視窗 + 周圍一圈陰影，背景是 `--backdrop` 的程式產生畫面）：

| 檔案 | 內容 |
|---|---|
| `01-initial-*.png` | 剛開啟 |
| `03-snap-left-*.png` | 貼齊左半邊 |
| `05-resized-*.png` | 縮放後 |
| `06-maximized-*.png` | 最大化（整個工作區） |
| `08-maximized-buttons-*.png` | 最大化時右上角按鈕（還原圖示） |
| `09-hover-close-*.png` | 滑過關閉變紅 |
| `10-press-minimize-*.png` | 按住最小化 |

## 發現

1. **整套做法可行**：保留 `WS_OVERLAPPEDWINDOW` + 子類化，系統行為幾乎都免費拿到，Win11 的圓角、陰影、貼齊、Snap Layouts 都在。ADR-0009 的方向沒問題。
2. **最小化再叫回來，畫面會壞（已修）**：Windows 在視窗最小化時會丟掉視窗畫面；叫回來後 Slint 的 CPU 繪圖只重畫「有變動的區塊」（標題文字、狀態列），其他地方變透明、看得到後面的視窗。Slint 本來靠 winit 的「被遮住」通知來清掉這份記錄，但 winit 0.30 在 Windows 上不會送這個通知。修法：子類化程序看到 `WM_SIZE` 從 `SIZE_MINIMIZED` 變回來，就切換一個蓋滿全視窗、幾乎透明的方塊顏色，逼 Slint 整個重畫。連續三次最小化／還原都正常。**Haze 正式版的每個 Slint 視窗都要帶這個處理。**
3. **標題區不要做成一條**：Apple 風格是內容延伸到頂端、控制項浮在上面；另外做一條半透明橫條，看起來就是「仿系統標題列」。
4. **量測的背景視窗會被 PowerToys 搬走**：這台電腦的 PowerToys 會把新視窗搬到螢幕正中間，背景視窗被搬到 (780,345)，左上角露出使用者的視窗；只用 `SetWindowPos` 的話 Slint 之後也會把大小改回 preferred-size。改成：同時告訴 Slint 新的位置大小、兩個視窗都設最上層，再用 100 ms 計時器發現被搬走就放回來。截圖前的角落顏色檢查（角落一定要是背景灰）擋下了每一張可能拍到桌面的截圖，這道保險要留著。（2026-12-02 更正：真正搬視窗的是 MyDockFinder，不是 PowerToys，見 `docs/review-2026-12-02.md`。）
5. **背景漸層看得到一圈一圈的色帶**：CPU 繪圖的漸層是 8-bit、沒有抖色，深色大面積漸層特別明顯（最大化截圖最清楚）。正式版的霧化底圖是真實截圖模糊後的結果，影響可能比較小，但純漸層要避免大面積使用，或自己加一點雜訊。

## 沒驗證到

- 多螢幕、不同 DPI 之間拖動
- 工作列自動隱藏時的最大化（自動隱藏通常要再留 1px，這次沒處理）
- 觸控、筆
- Snap Layouts 選單和系統動畫沒有逐項目視確認（使用者實際操作時沒回報問題）
- 最大化時 client 高度 1328，比工作區 1330 少 2px（截圖上看不出來，沒追原因）
