# 實驗 09：Chrome 設成全透明會不會畫壞、自己跳出來會不會露出

- 日期：2026-12-01～02
- 環境：Windows 11 Pro 10.0.26300，螢幕縮放 125%；Haze 正式版（`cargo build --release`，commit `f77d182` 之後）；使用者自己的 Google Chrome
- 這個實驗沒有另外寫程式，直接用 Haze 正式版上鎖，再用 `scratchpad/locked-state.ps1` 讀被鎖視窗的狀態（只讀看不看得見、透明度、位置大小、有沒有回應，**不讀標題、不截 Chrome 的畫面**）

## 要確認什麼

ADR-0002 留下來沒驗證的一點：上鎖時把真視窗設成 `WS_EX_LAYERED` + 透明度 0（實驗 05 的做法），對 Chrome 這種自己用顯示卡合成畫面的程式：

1. 會不會畫壞：解鎖後黑畫面、畫面卡住、動畫不動
2. 鎖住時 Chrome 自己把那個視窗叫出來，會不會露出內容

## 做法

使用者在 Chrome 開一個新視窗，只放公開網頁 `https://webglsamples.org/aquarium/aquarium.html`（WebGL 水族箱，一直用顯示卡畫），視窗最大化。

1. 按 Win+Alt+L 上鎖，讀被鎖視窗的狀態
2. 鎖住時按 Win+R 執行 `chrome https://example.com`：Chrome 會把網址開在最後用過的視窗，也就是被鎖的那個，等於 Chrome 自己試圖把它叫出來
3. 解鎖，使用者用眼睛看畫面

## 結果

| 項目 | 結果 |
|---|---|
| 上鎖後被鎖的視窗 | 看不見、`WS_EX_LAYERED`、透明度 0、有回應、最大化 2578×1345 |
| `chrome https://example.com` | Chrome 把網址開成被鎖視窗裡的新分頁，**沒有另開視窗** |
| 那一刻畫面上有沒有露出 | **沒有**，一下都沒閃到（使用者目視） |
| 解鎖後 | 畫面正常、水族箱照常動、維持最大化，example.com 分頁也在 |
| 霧化底圖 | 拍得到 WebGL 畫面（PW_RENDERFULLCONTENT），替身正常 |

鎖、解兩輪，結果一樣。

## 發現

1. **Chrome 設成全透明不會畫壞**，解鎖後顯示卡畫的內容照常更新。ADR-0002 的做法可以用在 Chrome。
2. **Chrome 自己把被鎖的視窗叫出來時不會露出內容**：守衛把它藏回去之前，它是全透明的。這是實際使用時最可能遇到的外洩情境（別的程式開連結、點通知）。
3. 順便發現並修好：**鎖最大化的視窗時，替身掛到螢幕右下外面**。替身一次就用 `SetWindowPlacement` 帶最大化顯示，Slint 隨後又調一次大小，Windows 以為是最大化、畫面卻停在還原後的位置。改成先放到還原後的位置，40 ms 後再 `ShowWindow(SW_MAXIMIZE)`。

## 沒驗證到的部分

- Edge、其他 Chromium 程式（Brave 在實驗 07 測過聲音，沒測全透明）、Electron 程式（Discord、VS Code 等）
- Chrome 被鎖時播影片的聲音、全螢幕影片
- 多螢幕、不同縮放比例的螢幕之間拖動替身
- 只用眼睛看，沒有逐格量畫面（實驗 05 用 DXGI 逐格量過測試視窗，0/160 露出）
