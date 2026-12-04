<div align="center">

<img src="assets/icon/haze-1024.png" alt="Haze" width="128">

# Haze

**點擊快捷鍵鎖住視窗，用主密碼或 Windows Hello 解開。**

[![Release](https://img.shields.io/github/v/release/lx-kvn/Haze?include_prereleases&label=release)](https://github.com/lx-kvn/Haze/releases)
[![Downloads](https://img.shields.io/github/downloads/lx-kvn/Haze/total)](https://github.com/lx-kvn/Haze/releases)
[![Tests](https://img.shields.io/github/actions/workflow/status/lx-kvn/Haze/ci.yml?branch=main&label=tests)](https://github.com/lx-kvn/Haze/actions/workflows/ci.yml)
![Platform](https://img.shields.io/badge/platform-Windows%2010%20%7C%2011-0078D4)
![Built with Rust](https://img.shields.io/badge/built%20with-Rust-B7410E?logo=rust)
![UI: Slint](https://img.shields.io/badge/UI-Slint-2379F4)
[![License: MIT](https://img.shields.io/badge/license-MIT-green)](LICENSE)

[English](README.md) · **繁體中文**

</div>

---

要離開座位，但聊天視窗、信箱或文件還開著？按 <kbd>Win</kbd>+<kbd>Alt</kbd>+<kbd>L</kbd>，你選中的視窗就會被一層霧模糊並鎖上，畫面上的其他視窗和應用程式則不被影響。想要繼續使用時就輸入主密碼或用 Windows Hello，那層霧就會消散，並把使用權交還給你。

<table align="center">
<tr><th>淺色模式</th><th>深色模式</th></tr>
<tr>
<td><img src="docs/screenshots/zh-TW/locked-light.png" alt="鎖住的視窗和解鎖卡片，淺色模式" width="400"></td>
<td><img src="docs/screenshots/zh-TW/locked-dark.png" alt="鎖住的視窗和解鎖卡片，深色模式" width="400"></td>
</tr>
</table>

## 功能

- **用快捷鍵鎖定視窗。** <kbd>Win</kbd>+<kbd>Alt</kbd>+<kbd>L</kbd> 鎖住目前的視窗，<kbd>Win</kbd>+<kbd>Alt</kbd>+<kbd>U</kbd> 一次解開全部。兩者都可以在設定中變更。
- **以替身代替原視窗。** 您選中的視窗將會隱藏起來，程式會在原位置放一個長得一樣，但經過模糊（或者是純色塊）的替身。替身可以移動、縮放、縮到工具列、最大化、貼齊螢幕邊緣進行螢幕分割，解鎖後原始視窗的位置狀態會與替身保持一致，若要將 Haze 關閉需要先解鎖。
- **模糊或純色遮罩。** 模糊模式是您選中的視窗內顯示的畫面模糊，純色是單純的一整塊顏色。兩種都會跟著系統的深淺色模式。
- **可使用主密碼或 Windows Hello 解鎖。** 主密碼是 4～12 位數字，打滿就自動解開，不用按 Enter。Windows Hello 的指紋、臉部辨識、PIN、安全金鑰都能用。如果您忘了主密碼，可以用 Windows Hello 或 Windows 帳號密碼重設。
- **系統預覽裡看不到。** 被鎖住的視窗不會出現在 Alt+Tab、Win+Tab、工作列縮圖。如果程式自己想把視窗叫出來，Haze 會再把它藏回去。
- **鎖住時將視窗靜音**（可選），解鎖後恢復原本的音量狀態。
- **當掉也不怕。** Haze 被強制關掉後，下次開起來會把視窗還回去，不會一直藏著。
- **防止暴力破解密碼。** 連錯 5 次後每次要等越來越久（最多 15 分鐘），等待期間 Windows Hello 照常能用。
- **繁體中文和英文介面**，預設跟著 Windows 的語言。

<table align="center">
<tr><th>純色遮罩</th><th>設定</th></tr>
<tr>
<td><img src="docs/screenshots/zh-TW/solid.png" alt="純色遮罩" width="400"></td>
<td><img src="docs/screenshots/zh-TW/settings.png" alt="設定頁" width="400"></td>
</tr>
</table>

## Haze 能做什麼、沒辦法做什麼

Haze 是「**防偷窺工具**」，可以幫你擋住閒雜人等偷看，但是 Haze 「**不是**」資安防護軟體，阻擋不了有心人士想要破解。能用你 Windows 帳號的人，從工作管理員把 Haze 結束，視窗就回來了。若需要保護資料，請直接鎖定 Windows（<kbd>Win</kbd>+<kbd>L</kbd>）。

另外：

- Haze 鎖的是**整個視窗**。瀏覽器、有分頁的記事本，同一個視窗裡的分頁會一起被鎖。
- **以系統管理員身分執行**的視窗鎖不了（Haze 用一般權限跑）。
- 只在 **Windows 11** 測過。Windows 10 應該可以，但還沒實測。

## 怎麼安裝

到 [**Releases**](https://github.com/lx-kvn/Haze/releases) 下載：

| 檔案 | 是什麼 |
|---|---|
| `Haze-x.y.z-setup-x64.exe` | 安裝檔。不需要系統管理員權限，只裝給你自己的帳號，會加上開始選單捷徑和解除安裝程式。 |
| `Haze-x.y.z-portable-x64.zip` | 免安裝版。解壓縮到任何地方，執行 `Haze.exe` 就好。 |
| `SHA256SUMS.txt` | 檔案的雜湊值，用來確認下載的檔案沒被改過。 |

> [!NOTE]
> **Haze 目前暫時還沒有程式碼簽章**，所以 Windows 會跳出「Windows 已保護您的電腦」。按**其他資訊 → 仍要執行**就可以了。
> 如果你想要自己編譯，程式碼在[這裡](#如果您想要自己編譯)。

從 0.1.2 開始，每個發布的檔案都是 GitHub Actions 直接從這個倉庫的程式碼編出來的。裝了 [GitHub CLI](https://cli.github.com/) 的話，可以自己確認：

```powershell
gh attestation verify Haze-x.y.z-setup-x64.exe --repo lx-kvn/Haze
```

第一次開啟時會請你設定主密碼，並告訴你它會開機自動啟動（當下就能關掉，之後也能在設定裡改）。之後它就住在右下角的系統匣。從 0.1.x 升級上來時，Haze 會請你把主密碼改成 4～12 位數字，改好才能上鎖。

### 解除安裝

先從系統匣選單**結束 Haze**（會要你驗證，通過後全部解鎖再結束）。解除安裝程式故意不會幫你關掉 Haze：強制關掉的話，被鎖住的視窗要等 Haze 再開才會回來。接著到**設定 → 應用程式**解除安裝，過程中會問你要不要一起刪掉 `%APPDATA%\Haze` 裡的設定和主密碼。

## 如果您想要自己編譯

需要 Rust 1.93 以上，以及 MSVC 編譯工具（Visual Studio Build Tools，勾「使用 C++ 的桌面開發」）。

```powershell
git clone https://github.com/lx-kvn/Haze.git
cd Haze
cargo build --release
# → target\release\Haze.exe
```

要連安裝檔和 zip 一起做，先裝 [Inno Setup 6](https://jrsoftware.org/isinfo.php)，再執行 `pwsh -File tools/build-release.ps1`。詳見 [docs/release.md](docs/release.md)。

## 怎麼做的

Rust ＋ [`windows`](https://github.com/microsoft/windows-rs) crate 處理所有 Windows 系統呼叫，介面用 [Slint](https://slint.dev)（CPU 繪圖）。標題列、解鎖卡片、系統匣選單都是 Haze 自己畫的，參考 Apple 的設計風格，學習這套設計語言是這個專案的目的之一。

設計上的決定都寫成 ADR 放在 [`docs/adr/`](docs/adr/)，背後的技術驗證在 [`experiments/`](experiments/)。

> **此專案借助 Claude（Anthropic 出品的 AI）完成。** 程式碼、實驗是跟 AI 一起寫的。非常歡迎回報 bug 和幫忙看程式碼。

## 授權條款

[MIT](LICENSE)
