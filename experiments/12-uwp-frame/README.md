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

## 還沒做、還沒驗證

- Microsoft Store 沒測，推測一樣（同樣是 ApplicationFrameHost 外框）。
- Alt+Tab 縮圖還沒找到辦法清掉。
- 「剛鎖下去那一小段時間看得到內容」：B 的做法應該能解決預覽那部分，要放進 Haze 後再請使用者看。
