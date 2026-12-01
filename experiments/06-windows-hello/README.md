# 實驗 06：Windows Hello

- 日期：2026-12-01
- 環境：Windows 11 Pro 10.0.26300，Rust 1.93.0，Slint 1.18.1（fluent 樣式、winit + CPU 繪圖），`windows` crate 0.62.2
- 編譯：`cargo build --release`（共用 target：`$env:CARGO_TARGET_DIR = 'D:\Github\Haze_專案\cargo-target-exp'`）
- exe：`D:\Github\Haze_專案\cargo-target-exp\release\haze-exp06.exe`（10.5 MB）
- 量測／截圖：`pwsh -File capture.ps1`（PowerShell 7）

## 要確認什麼

1. Rust 能不能叫出 Windows Hello 系統驗證視窗（指紋、臉、PIN），拿到「通過／失敗／取消／這台電腦沒有 Hello」這幾種結果。
2. 驗證視窗會不會出現在替身視窗前面，不會被擋住；替身設成最上層（topmost）、全螢幕時也一樣嗎？

## 做法

程式開一個「替身模擬」視窗（1000×650，背景是程式產生的柔和漸層，模擬霧化），中間是解鎖卡片：標題「記事本 已鎖定」、密碼框（不檢查）、兩顆按鈕、狀態文字。卡片最下面有「畫面心跳」計數器，每 50 ms 加一，用來看驗證期間 UI 執行緒有沒有被卡住。

用到的 API（WinRT `Windows.Security.Credentials.UI.UserConsentVerifier`）：

| 用途 | API | 說明 |
|---|---|---|
| 查可不可用 | `UserConsentVerifier::CheckAvailabilityAsync()` | 不會跳視窗。回傳 Available／DeviceNotPresent／NotConfiguredForUser／DisabledByPolicy／DeviceBusy |
| 叫驗證視窗（主按鈕） | `IUserConsentVerifierInterop::RequestVerificationForWindowAsync(替身 HWND, 訊息)` | 桌面程式的正規做法：驗證視窗掛在替身底下 |
| 對照組 | `UserConsentVerifier::RequestVerificationAsync(訊息)` | UWP 用的、不帶視窗代碼。桌面程式常見問題是視窗跑到後面，或直接失敗 |

驗證結果：Verified、DeviceNotPresent、NotConfiguredForUser、DisabledByPolicy、DeviceBusy、RetriesExhausted、Canceled。

主按鈕有兩種等待方式（`--wait`），都不會在 UI 執行緒上同步等待：

- `callback`（預設）：UI 執行緒發出請求，用完成回呼（`SetCompleted`，windows-rs 的 `when()`）收結果，回呼在系統執行緒池上跑，再用 `slint::invoke_from_event_loop` 回 UI 執行緒更新畫面。
- `thread`：整個請求在背景執行緒發出，`join()` 同步等，UI 執行緒完全不碰。看「從別的執行緒拿替身的 HWND 去叫」會不會有問題。

每次驗證都會印到 stdout，並 append 到 `results/hello-log.csv`：

| 欄位 | 意思 |
|---|---|
| pressed_at | 按下按鈕的時間 |
| mode | hwnd-callback／hwnd-thread／nohwnd |
| topmost | 替身是不是最上層 |
| availability | 按下當時查到的可用性 |
| result | 結果列舉值，或 Error |
| verify_ms | 發出請求 → 拿到結果 |
| total_ms | 按下按鈕 → 拿到結果（含查可用性） |
| ui_max_gap_ms | 驗證期間畫面心跳最大間隔，正常應該在 50～70 ms 左右；很大代表 UI 執行緒被卡住 |
| error | 呼叫失敗時的 HRESULT 和訊息 |

畫面上用白話顯示結果：「通過，解鎖了」「取消了」「試太多次了」「這台電腦沒有設定 Windows Hello」等。

### 參數

```
haze-exp06 [--check] [--topmost] [--fullscreen] [--wait callback|thread]
           [--auto <秒>] [--auto-target main|nohwnd] [--quit-after <秒>]
```

- `--check`：只印 `CheckAvailabilityAsync` 的結果就結束，不開視窗、不跳驗證。
- `--topmost`：替身設成最上層視窗。
- `--fullscreen`：替身蓋滿主螢幕。
- `--auto <秒>`：啟動後幾秒自動按按鈕；`--auto-target nohwnd` 改按對照組。
- `--quit-after <秒>`：拿到第一個結果後幾秒自動結束。

### capture.ps1

啟動替身 → 幾秒後自動按 Hello → 在按下後 1.5 秒、4 秒各做兩件事：

1. 用 `EnumWindows`（由上到下的 z-order）列出排在替身上面的所有可見視窗：行程名、類別名、是否 topmost、有沒有跟替身重疊、owner。找到 Hello 驗證視窗（`CredentialUIBroker` 行程或 `Credential*` 類別）就標出它在第幾層。**這是判斷「有沒有被擋住」的客觀證據。** 其他行程的視窗只印行程名和類別，不印標題，避免印出使用者的私人資訊。
2. 只截替身視窗範圍存 PNG。

結果放 `results/zorder-*.txt`、`results/capture-*.png`、`results/run-*.log`。

```
pwsh -File capture.ps1                       # 一般替身，主按鈕（callback）
pwsh -File capture.ps1 -Wait thread          # 主按鈕改背景執行緒等待
pwsh -File capture.ps1 -Topmost              # 替身最上層
pwsh -File capture.ps1 -Topmost -Fullscreen  # 最上層＋全螢幕
pwsh -File capture.ps1 -Target nohwnd        # 對照組
pwsh -File capture.ps1 -NoHello              # 自我測試：不叫 Hello，只開替身、列 z-order、截圖
```

## 跟使用者配合的步驟

> 每一步都會跳出真的 Windows Hello 驗證視窗，要使用者坐在電腦前。電腦必須是**解鎖狀態**（鎖定畫面時截圖只會拍到鎖定畫面，capture.ps1 會提示）。

0. 先跑 `haze-exp06 --check`，確認可用性是 Available。
1. **通過**：`pwsh -File capture.ps1`，驗證視窗出現後，用指紋／臉／PIN 正常驗證。畫面應該顯示「通過，解鎖了」。
2. **取消**：同上，驗證視窗出現後按「取消」（或按 Esc）。應該顯示「取消了」。
3. **失敗（RetriesExhausted）**：
   - 指紋：用沒有登錄的手指一直試，直到 Windows 說嘗試太多次。
   - 臉：遮住臉或換人，讓它一直認不出來。不過臉部辨識失敗時，通常只會停在「無法辨識」並提供改用 PIN，不一定會回 RetriesExhausted，要實測看看。
   - PIN：打錯 PIN 時，驗證視窗通常是原地顯示「PIN 不正確」讓你重打，**不會**回傳失敗給程式；連錯很多次會觸發 Windows 自己的 PIN 防暴力等待（甚至要輸入 A1B2C3），這會影響使用者登入 Windows，**不要刻意去觸發**，只記錄「打錯一次 PIN 的行為」就好。
   - 結果如果拿不到 RetriesExhausted，就照實記錄「實際會回什麼、或根本不會回失敗」。
4. **這台電腦沒有 Hello**：不要為了測試去改群組原則或移除 Hello 設定。能做的是：
   - 記錄 `--check` 在這台電腦的結果（Available）。
   - 程式碼裡 DeviceNotPresent／NotConfiguredForUser／DisabledByPolicy／DeviceBusy 都有對應的白話文字，邏輯上已處理，但這次沒實測。
   - 之後如果有沒設 Hello 的電腦或虛擬機（例如 Windows Sandbox 預設沒有 Hello），可以在那邊跑 `--check` 和按主按鈕補測。
5. **被擋住測試**：`capture.ps1 -Topmost`、`capture.ps1 -Topmost -Fullscreen` 各跑一次，看 zorder 檔案裡 Hello 視窗是不是排在替身之上、截圖裡看不看得到驗證視窗。驗證完按取消或通過都可以。
6. **兩種等待方式比較**：`-Wait thread` 跑一次，比較 csv 裡的 ui_max_gap_ms、結果是不是一樣。
7. **對照組**：`capture.ps1 -Target nohwnd`，看驗證視窗會不會出現、出現在哪裡（前面或後面）、還是直接回 Error。

## 結果

2026-12-01，2560×1440、125%，單螢幕。這台電腦的 Windows Hello **只有設 PIN**（沒有指紋、臉）。使用者坐在電腦前操作。明細：`results/hello-log.csv`、`zorder-*.txt`、`run-*.log`。

| 情境 | 模式 | 結果列舉值 | 畫面文字 | 耗時（含使用者輸入） | 驗證視窗在替身之上？ |
|---|---|---|---|---|---|
| 通過 | hwnd-callback | Verified | 通過，解鎖了 | 4.0 s | 是（使用者直接輸入） |
| 取消 | hwnd-callback | Canceled | 取消了 | 3.1 s | 是，截圖可見，owner = 替身 |
| 打錯一次 PIN 再取消 | hwnd-callback | Canceled | 取消了 | 7.0 s | 是 |
| 沒有 Hello | — | 只記錄 `--check`：Available（48～104 ms） | | | |
| 替身最上層 | hwnd-callback | Verified | 通過 | 8.9 s | 是：驗證視窗也變成最上層（`topmost=True`），排在替身上面 |
| 替身最上層＋全螢幕 | hwnd-callback | Verified | 通過，解鎖了 | 3.1 s | 是，截圖可見驗證視窗在全螢幕替身中間 |
| 背景執行緒等待 | hwnd-thread | Verified | 通過 | 3.3 s | 是（使用者直接輸入） |
| 不帶視窗代碼（對照） | nohwnd | Verified | 通過 | 7.9 s | **否**：出現在螢幕左上角 (0,30)，z-order 排在替身**後面**，而且**沒有拿到焦點**，使用者要先點它才能輸入 |

畫面心跳（驗證期間 UI 執行緒最長間隔）：53～80 ms，只有「最上層」那輪 131 ms；兩種等待方式都沒卡住 UI。

截圖（只截替身範圍，四邊內縮 4px）：`capture-*-1.5s.png` / `-4s.png`，秒數是從腳本啟動算的大概值，實際上是按下後約 1.5～3 秒。

## 發現

1. **可行，用 `RequestVerificationForWindowAsync(替身 HWND)` 就對了**：驗證視窗（`CredentialUIBroker.exe` 的 `Credential Dialog Xaml Host`）的 owner 就是替身，所以一定排在替身上面；替身是最上層時，它也跟著變成最上層；替身全螢幕時，它出現在替身正中間。不需要另外處理 z-order。
2. **一定要帶視窗代碼**：不帶的對照組，驗證視窗跑到螢幕左上角、排在替身後面、拿不到焦點。如果替身是全螢幕，使用者會完全找不到它。
3. **打錯 PIN 不會回傳失敗**：驗證視窗原地提示「PIN 不正確」讓使用者重打，程式什麼都收不到；使用者放棄時收到的是 Canceled。`RetriesExhausted` 在只有 PIN 的電腦上實際上拿不到（連錯會觸發 Windows 自己的 PIN 鎖定，刻意沒測）。所以 Haze 畫面上「失敗」跟「取消」可以用同一種處理：回到解鎖畫面，讓使用者再按一次或改用主密碼。
4. **剛跳出來的前 1～2 秒，驗證視窗是 cloaked（DWM 還沒顯示）**，而且一開始可能短暫排在替身後面（背景執行緒那輪），之後才浮到上面。偵測「驗證視窗出現了沒」不能只看 z-order 的第一個瞬間。
5. **驗證視窗截圖拍得到**（沒有設成禁止截圖），內容只有「請確認是您」、我們傳的訊息、PIN 欄位，沒有帳號名稱。
6. 等待方式：`callback`（完成回呼在系統執行緒池上，再 `invoke_from_event_loop` 回 UI）和 `thread`（背景執行緒 `join()`）結果一樣，UI 都不會卡。正式版用 `callback` 就好，比較省執行緒。
7. 量測腳本的教訓：截圖範圍外框最上緣幾個像素會拍到上面別的視窗；「最上層」那輪按下後約 3 秒的截圖拍到了系統的工作切換畫面（裡面有使用者其他視窗），已刪除、沒有進 Git。原因沒確定，可能是使用者當時按了切換視窗的快速鍵。之後這類截圖要加跟實驗 04 一樣的檢查（截圖前確認前景視窗和範圍內只有自己的視窗）。

## 沒驗證到

- 「這台電腦沒有 Hello」的各種結果（DeviceNotPresent／NotConfiguredForUser／DisabledByPolicy／DeviceBusy）沒有實際製造出來，只有程式碼對應。
- 多螢幕、高 DPI 不同縮放比例下驗證視窗的位置。
- 指紋、臉部辨識（這台只有 PIN），以及 `RetriesExhausted`。
- 真正的替身會用 Haze 自己的視窗屬性（不搶焦點、工作列分組等，見 ADR-0002），這裡只是一般 Slint 視窗。
