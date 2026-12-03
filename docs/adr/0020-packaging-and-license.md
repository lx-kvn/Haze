# ADR-0020：MIT 授權、Inno Setup 安裝檔加免安裝 zip、README 英文為主

- 狀態：已接受
- 日期：2026-12-03

## 決定

- **授權：MIT**。最寬鬆、最常見，跟使用者其他專案一樣；之後自己上架 Store 收費也不受影響（ADR-0019）。
- **README**：`README.md` 英文、`README.zh-TW.md` 繁體中文，最上方互相連結。徽章用 Shields.io。
- **GitHub 倉庫**：`lx-kvn/Haze`，先設私人，使用者看過 README 和 Release 再切成公開。**2026-12-03 v0.1.1 發布後切成公開**（公開前掃過整個 Git 歷史，沒有密碼、金鑰或個人路徑）。
  （使用者的 GitHub 帳號從 `Lai-xuan` 改名成 `lx-kvn`，`gh` 登入狀態顯示的舊名字不用管。）
- **Topics**（17 個）：`privacy`、`privacy-tool`、`window-lock`、`app-lock`、`screen-privacy`、`windows-hello`、`windows`、`windows-10`、`windows-11`、
  `desktop-app`、`system-tray`、`utility`、`rust`、`slint`、`win32`、`windows-rs`、`apple-design`。
  刻意不放 `security`：Haze 不是資安工具（ADR-0001），放了會誤導。
- **打包：Inno Setup 6 安裝檔 ＋ 免安裝 zip**，細節見 `docs/release.md`。

## 考慮過的選項

| 選項 | 為什麼沒選 |
|---|---|
| 使用者自己的 mac-style-windows-installer | 有特色，但它是 Python 用 PyInstaller 打包成的 exe，這類檔案比較容易被防毒誤判，安裝檔也大很多，還要靠 WebView2。沒簽章的情況下，誤判會讓信任問題更嚴重。 |
| 只給 zip | Haze 是單一 exe、資料在 `%APPDATA%`，其實不太需要安裝程式；但開始選單捷徑、解除安裝、清掉開機自動啟動都要使用者自己來。所以 zip 保留當第二選擇。 |
| WiX（MSI） | 設定比 Inno Setup 繁瑣，個人小工具用不到 MSI 給企業派送的好處。 |

## 影響

- 不管用哪個工具都沒簽章，SmartScreen 一樣會跳警告；README 要寫怎麼放行。
- 安裝檔不能強制關掉 Haze（見 `docs/release.md`）。
