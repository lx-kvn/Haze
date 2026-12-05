# 實驗 12：商店式程式（設定、Microsoft Store）被鎖時露出來

- 日期：2026-12-05
- 環境：Windows 11 Pro 10.0.26300，有跑 MyDockFinder
- 工具：`examples/uwp_probe.rs`（只讀類別、可見、隱形、透明度、擁有者、前景，**不讀標題、不截圖**）
- 實測對象：使用者自己開著的 Windows「設定」（先問過、使用者在旁邊看工作列）

## 起因

使用者回報（待辦第 6 項）：鎖住「設定」或「Microsoft Store」之後

1. 工作列按鈕還在，看得出在跑，滑鼠移上去有預覽
2. Haze 跳出兩個視窗：一個「設定」、一個「Application Frame Host」
3. 剛鎖下去那一小段時間，預覽看得到內容

其他程式（Chrome、檔案總管、Discord、Steam）沒有這個問題。

## 這類視窗長什麼樣子

```
ApplicationFrameWindow             ApplicationFrameHost.exe   ← 最上層外框，Haze 鎖的是它
  ├ ApplicationFrameTitleBarWindow ApplicationFrameHost.exe
  ├ Windows.UI.Core.CoreWindow     SystemSettings.exe         ← 程式自己的內容（本身就是 layered、透明度 255）
  └ ApplicationFrameInputSinkWindow ApplicationFrameHost.exe
```

另外還有一個隱形（cloak=2，系統藏的）、136×38 的空外框，跟這次無關。

- Haze 取名稱、圖示、程式規則、靜音都是看最上層視窗的程式，所以拿到的是 `ApplicationFrameHost.exe`，
  替身標題就變成「Application Frame Host」。這就是第 2 點的「兩個視窗」：工作列上設定自己的按鈕還在，再加上 Haze 替身的按鈕。

## 結果

每一輪都是把外框藏起來一段時間再放回，使用者看工作列預覽和 Alt+Tab。

| 做法 | 外框真的藏了 | 點工作列按鈕 | 工作列預覽 | Alt+Tab | 備註 |
|---|---|---|---|---|---|
| 現在 Haze 的做法：外框透明 → 藏 | 是 | 系統把前景切給它，但它還是藏著、打不開 | 有一點變形的舊畫面 | 有這一格、看得到內容，點不進去 | |
| 上面再加 `ITaskbarList::DeleteTab` | 是 | 同上 | 同上 | 同上 | 按鈕沒被拿掉，沒效 |
| A：先縮小再藏 | 是 | | 有畫面 | 有內容 | 縮小時系統重拍一張完整的存起來，更糟 |
| B：外框透明、等 300 ms 再藏 | 是 | | **空的** | 有內容 | |
| C：外框和內層都透明、等 300 ms 再藏 | 是 | | **空的** | 有內容 | |
| D：兩層都透明、等 300 ms、縮小、再藏 | 是 | | 空的 | 有內容 | **副作用**：Alt+Tab 能把透明外框叫到前面，擋住滑鼠 |

工作列按鈕在每一種做法都還在。

## 發現

- 這類程式的工作列按鈕和 Alt+Tab 項目，是系統另外管的，跟視窗看不看得見無關。把外框藏起來、叫工作列拿掉按鈕都去不掉。
- 視窗本身是真的鎖住的：點按鈕、點 Alt+Tab 都打不開，系統只會把「前景」切給一個看不見的視窗。
- **工作列預覽**拍的是外框當下的樣子，所以先變透明、等畫面更新一下再藏（B），預覽就是空的。
- **Alt+Tab 縮圖**是系統另外存的舊照片，上面幾招都換不掉。縮小時會重拍（A 證明），但先透明再縮小（D）還是看得到內容，而且會讓外框被叫回來，不採用。
- 實驗工具踩到的坑：輸出接給 `Select-Object -First N` 時管道會先關掉，工具在放回之前就當掉，設定被留在藏起來的狀態（當場手動放回，使用者確認正常）。之後跑這個工具不要截斷輸出。

## 放進 Haze（2026-12-05，使用者決定先修這兩項）

1. **名稱、圖示、程式規則、靜音改看裡面那層程式**：`WindowInfo` 多了 `app_pid`／`app_exe_path`。
   外框和守衛、當機還原的核對照舊用外框自己的 `pid`／`exe_path`。設定的檔案描述是「設定」。
2. **藏法改成 B**：替身蓋好（34 ms）之後，真視窗先變全透明，再等 `FRAME_FADE_MS`（300 ms）才藏。
   只對外框類別 `ApplicationFrameWindow` 這樣做，其他程式照舊。中途取消（目標不見、全部解鎖、結束 Haze）會把透明度放回。
   沒有試 C（連裡面那層一起透明）：實驗裡 C 跟 B 結果一樣。

使用者用測試版 Haze 鎖「設定」實測：替身顯示「設定」和齒輪圖示、工作列預覽是空的、解鎖後正常（紀錄寫的是 `SystemSettings.exe`）。

**更正（2026-12-06）**：之後再測，設定和 Microsoft Store 鎖住時，滑鼠停在工作列按鈕上**又看得到完整畫面**；
移到預覽小圖上、讓它變全螢幕預覽時才看不到。還出現過「移到設定的按鈕上卻顯示商店的預覽」。
所以 B 的做法**不能算修好預覽**，第一次看到空白可能只是剛好。B 還留在程式裡（沒有壞處），但預覽外洩算還沒解決。

## Microsoft Store 的名稱和圖示（2026-12-06）

0.2.0 發布後使用者確認：Microsoft Store 的替身顯示 `WinStore.App.exe`、沒有圖示。

- 名稱：商店安裝的程式改用開始功能表裡的名稱。跟 Windows 要這個程式的「應用程式識別碼」（`GetApplicationUserModelId`），
  再到開始功能表的應用程式資料夾（`FOLDERID_AppsFolder`）找到它、讀顯示名稱（`appinfo::packaged_app_name`）。
  實測：Microsoft Store、設定、Apple Music、Spotify 都對；一般程式（Haze、檔案總管）查不到、照舊用檔案描述。
- 圖示：開始功能表給的圖示很多是**單色透明底**的版本（Spotify 白色、Apple Music 黑色音符），不能優先用。
  順序改成：執行檔自己的圖示 → 開始功能表的圖示 → 通用程式圖示（`appinfo::exe_own_icon`、`packaged_app_icon`、`icon`）。
  Microsoft Store 的執行檔沒有圖示，原本的 `icon` 在 Haze 裡會退回通用圖示（小工具裡連通用圖示都拿不到，所以一開始沒發現），要拆開才走得到開始功能表那一步。
- 跟開始功能表要圖示只能用 `SIIGBF_RESIZETOFIT`（拿到 44 px，替身自己縮）；`SIIGBF_ICONONLY` 一直回 E_PENDING，等 2 秒也一樣。
- 小工具：`examples/packaged_app.rs <pid> [資料夾]` 印出名稱、存開始功能表的圖示。

使用者實測：Microsoft Store 顯示名稱和購物袋圖示、Apple Music 和 Spotify 名稱圖示都對。

## 還沒做、還沒驗證

- **工作列預覽還會露出內容**（不穩定，見上面「更正」），還沒找到辦法。
- **工作列按鈕還在、Alt+Tab 看得到舊畫面（點不進去）**：試過的方法都去不掉，先不修，算已知限制。
- 等 300 ms 是實驗裡唯一試過的數字，更短行不行沒試；而且它對預覽到底有沒有用也不確定。
