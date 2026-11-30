# 實驗 03：用 C# + WPF 做一樣的解鎖畫面，跟 Slint 比較

- 日期：2026-12-01
- 環境：Windows 11 Pro 10.0.26300，.NET SDK 10.0.303，WPF 開啟 Fluent（Win11）主題 `ThemeMode="Light"`
- 編譯：見下方「發佈方式」
- 量測：`pwsh -File compare.ps1`，先編好實驗 02 和實驗 03，每種跑 3 次

畫面內容、底圖產生方式、模糊演算法都跟實驗 02 一模一樣。

## 發佈方式

| 名稱 | 指令 | 說明 |
|---|---|---|
| `wpf-fd` | `dotnet publish -c Release -r win-x64 --self-contained false -o out/fd` | 使用者電腦要先裝 .NET 10 執行環境 |
| `wpf-fd-software` | 同上，執行時設 `HAZE_WPF_SOFTWARE=1` | 強制 WPF 只用 CPU 繪圖，跟 Slint 公平比較 |
| `wpf-single` | 加上 `--self-contained true -p:PublishSingleFile=true -p:IncludeNativeLibrariesForSelfExtract=true` | 單一 exe，不用另外裝東西 |
| `wpf-single-zip` | 再加上 `-p:EnableCompressionInSingleFile=true` | 單一 exe，壓縮過 |

## 結果（3 次的範圍）

| 版本 | 檔案大小 | 程式啟動 → 第一個畫面 | 工作集 | 私有記憶體 |
|---|---|---|---|---|
| **Slint（CPU 繪圖）** | **11.6 MB** | **約 0.11～0.12 秒**¹ | **37 MB** | **16 MB** |
| WPF（GPU） | 0.15 MB＋要裝 .NET | 1.16～1.30 秒 | 155～163 MB | 120～123 MB |
| WPF（CPU） | 0.15 MB＋要裝 .NET | 1.07～1.18 秒 | 129～144 MB | 70～84 MB |
| WPF 單一 exe | 133 MB | 1.24～1.28 秒 | 152～158 MB | 111～124 MB |
| WPF 單一 exe 壓縮 | 62 MB | 1.24～1.47 秒 | 240～254 MB | 163～178 MB |

模糊耗時兩邊都約 80～90 ms，差不多。

¹ Slint 量的是「從 main 開始到開始處理畫面」。Rust 程式在 main 之前幾乎不用準備什麼，所以跟 WPF 的「從程式啟動算起」可以直接比。從外部量到的視窗出現時間，兩邊都落在 0.6～1.1 秒，但那包含 PowerShell 啟動程式和輪詢的額外時間，誤差太大，不拿來比。

截圖：`results/*.png`

## 發現

- **外觀幾乎一樣**：WPF 開了 Fluent 主題之後，按鈕、輸入框都很像 Win11，跟 Slint 的 fluent 樣式放在一起很難分出差別。小差異是 WPF 的密碼框沒有內建「輸入主密碼」這種提示文字，要自己做。
- **WPF 字變糊，可以修**：第一版的 WPF 截圖，字明顯比 Slint 糊。原因是陰影特效加在卡片上，WPF 會把整張卡片連同裡面的字先畫成一張點陣圖再套陰影，字就糊了。另外字的位置沒有對齊到整數像素，也會讓字變糊。修法是把陰影移到另一個獨立的框、加上 `UseLayoutRounding="True"` 和 `TextOptions.TextFormattingMode="Display"`。修完之後字跟 Slint 一樣銳利，見 `results/sharpness-compare.png`（上：Slint，中：WPF 修之前，下：WPF 修之後）。表格裡的數字是修之前量的，修完後單次量到私有記憶體約 110 MB，跟修之前差不多。
- **記憶體**：WPF 最省的情況（CPU 繪圖）私有記憶體也有 70～84 MB，大約是 Slint 的 5 倍。我之前估的「50～80 MB」是低估了。
- **啟動**：WPF 第一個畫面要 1.1～1.3 秒，Slint 大約 0.1 秒。
- **檔案大小**：WPF 如果要做成「下載就能用、不用另外裝 .NET」的單一 exe，會是 62～133 MB；壓縮版雖然比較小，但每次啟動都要先解壓縮，記憶體反而暴增到 240 MB 以上。
- **測試當下顯示卡有其他很吃顯示卡記憶體的程式在跑**：用顯示卡繪圖的數字（實驗 02 的 FemtoVG、本實驗的 WPF GPU）可能被拖慢、偏高，之後要在顯示卡閒置時重量。CPU 繪圖的數字比較不受影響。

## 結論

在「常駐背景的小工具」這個用途上，Rust + Slint（CPU 繪圖）在記憶體、啟動速度、發佈檔大小三項都明顯贏。WPF 的優勢是開發和修改比較容易，這點量不出來。
