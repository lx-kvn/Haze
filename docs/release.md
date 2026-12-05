# 發布流程

- 建立日期：2026-12-03
- 決定：ADR-0019（開源加贊助）、ADR-0020（打包方式）
- 要照步驟發一版時，用 skill `.claude/skills/release/SKILL.md`（叫 Claude「發新版」）。這份文件記的是「為什麼這樣做」和踩過的坑。

## 發出去的東西

每一版在 GitHub Release 放三個檔：

| 檔案 | 怎麼來的 |
|---|---|
| `Haze-<版本>-setup-x64.exe` | Inno Setup 6 編的安裝檔（`installer/haze.iss`） |
| `Haze-<版本>-portable-x64.zip` | `Haze.exe` ＋ `LICENSE.txt` |
| `SHA256SUMS.txt` | 上面兩個檔的 SHA-256 |

全部由 `pwsh -File tools/build-release.ps1` 產生，放在 `dist/<版本>/`（不進 Git）。腳本會：讀 `Cargo.toml` 的版本 → `cargo test --release` → `cargo build --release` → 確認 exe 沒依賴 `VCRUNTIME140.dll` → 打包 zip → 編安裝檔 → 算雜湊值。

**0.1.2 起，發布的檔案由 GitHub Actions 跑這支腳本產生**（推 `v*` 標籤觸發，見下面「CI」），附建置來源證明。0.1.0、0.1.1 是本機打包的，沒有來源證明。

## 重要的設定和理由

- **C 執行環境包進 exe**（`.cargo/config.toml` 的 `crt-static`）：不然沒裝 VC++ 可轉散發套件的電腦開不起來。這個設定改了編譯參數，第一次會整個重編。
- **exe 裡要有版本資訊**（`build.rs` 的 `version_info`，2026-12-04 加）：0.1.0、0.1.1 的 exe 在檔案總管「內容 → 詳細資料」裡描述、版本、產品名稱、著作權全空（使用者發現）。
  現在跟圖示一起塞進自己產生的 .res：版本號讀 `Cargo.toml`（改版本號會自動重產），發行者 `lx-kvn`、著作權 `Copyright (c) 2026 lx-kvn. MIT License.`。
  驗證：`(Get-Item Haze.exe).VersionInfo`。安裝檔本身的版本資訊在 `installer/haze.iss` 的 `VersionInfo*`。
- **安裝檔不要系統管理員權限**（`PrivilegesRequired=lowest`）：Haze 本來就用一般權限跑，開機自動啟動也寫在 HKCU。裝到 `%LOCALAPPDATA%\Programs\Haze`。
- **安裝／解除安裝絕對不能強制關掉 Haze**（`CloseApplications=no`）：
  被鎖的視窗要等 Haze 重開才會還原（ADR-0012），解除安裝後 Haze 不會再開，那些視窗就永遠藏著。
- **Haze 在跑時，安裝程式請 Haze 自己結束**（v0.1.1 起）：
  - 解除安裝在「確定要移除嗎」之後（`usAppMutexCheck`），安裝／升級在按下「安裝」之後（`PrepareToInstall`），
    設起具名事件 `Haze-RequestExit-…` → Haze 走跟系統匣「結束 Haze」一樣的流程：跳驗證 → 全部解鎖 → 結束。安裝程式等它結束再繼續。
  - 使用者在驗證視窗按取消 → Haze 設起 `Haze-ExitCancelled-…` → 安裝程式不再等，跳說明：解除安裝可以「重試／取消」，安裝停在「準備安裝」頁（按上一步、下一步重試）。
  - 安裝停下來時的說明（`HazeStillRunningSetup`，2026-12-04 改）：先講「按上一步、下一步，在 Haze 的視窗驗證」，再補「也可以先從系統匣結束」（舊版 0.1.0 收不到請求，只能這樣）。Inno 內建接在後面的 `CannotContinue`「Setup cannot continue. Please click Cancel to exit.」跟重試矛盾，在 `[Messages]` 改成「To leave Setup, click Cancel.」，這句也用在「上次安裝沒做完要重開機」，兩種情況都說得通。使用者看過畫面確認。
  - 送出請求前先 `AllowSetForegroundWindow`，Haze 的驗證視窗才跳得到最前面。
  - 舊版 Haze（0.1.0）沒有這兩個事件，收不到請求 → 直接跳說明，請使用者從系統匣結束。
  - 不用 Inno Setup 內建的 `AppMutex`：它只會說「程式在執行」，不說為什麼、怎麼結束。
  - mutex 和兩個事件的名字要跟 `src/win/instance.rs` 一樣，**改了其中一邊要一起改**。
  - 為什麼要驗證而不是直接結束：不然「解除安裝」就變成不用密碼就能解開視窗的路（雖然 ADR-0001 本來就不擋工作管理員，但不要多開一條更順手的）。
  - **坑：已開著 0.1.1 再裝一次，驗證視窗一跳出來兩邊就卡死**（2026-12-04 使用者回報，只能從工作管理員關 Haze）。
    安裝程式等 Haze 結束時，畫面執行緒在 `Sleep(200)` 迴圈裡、完全不處理視窗訊息，而它的視窗正是前景視窗。
    Haze 開驗證視窗時要搶焦點，舊做法會先把自己的輸入跟前景程式接在一起（`AttachThreadInput`），接上之後切換焦點要等對方回應
    → Haze 等安裝程式醒來、安裝程式等 Haze 結束，互等到安裝程式的 10 分鐘上限。
    `examples/foreground_hang.rs` 重現：前景執行緒睡 6 秒，搶焦點卡了 5737 ms；修好後 123 ms、照樣搶得到。
    修法（Haze 端，0.1.2 起）：`win/window_info.rs` 的 `force_foreground` 先用 `SendMessageTimeoutW(WM_NULL, 100 ms)` 問前景程式有沒有在回應，沒回應就不接、只呼叫 `SetForegroundWindow`（安裝程式已經 `AllowSetForegroundWindow`，搶得到）。
    解除安裝那條 0.1.1 真機測過沒卡，推測是因為那時前景是設定或控制台（有在回應），不是睡著的安裝程式視窗。
    安裝程式端也改了（0.1.2 起，使用者決定兩邊都改）：等 Haze 結束時不再 `Sleep` 乾等，改成 `WaitPumping` 邊等邊處理視窗訊息（PeekMessage／DispatchMessage），
    這樣 0.1.1 的 Haze 搶焦點也不會被拖住，安裝程式視窗也不會變成「沒有回應」。
    邊等邊處理訊息代表使用者在等的時候按得到按鈕，所以等的期間擋掉「上一步」「下一步」，「取消」和關視窗在 `CancelButtonClick` 裡不理（要中止就在 Haze 的驗證視窗按取消）。
    `MSG` 用 12 個 32 位元欄位湊 48 bytes：只是轉交、不讀內容，32、64 位元都放得下。Pascal Script 沒有內建 `GetTickCount`，要自己宣告。
    解除安裝那條也走 `WaitPumping`，但解除安裝程式不能碰 `WizardForm`，按鈕那段只放在 `PrepareToInstall`。
- **安裝程式請 Haze 結束時，解鎖的視窗不要擋在安裝程式前面**（2026-12-04 使用者回報「A 會被拉到最上層」，0.1.2 起）。試了四版才對，用 `tools/foreground-trace.ps1`（每 25 ms 記前景和前後順序，只記程式名和視窗類別）看清楚：
  1. 解鎖預設會把真視窗叫到前面、給焦點。安裝程式請結束時改成不叫（`App::unlock` 的 `activate`）。光這樣不夠：驗證視窗關掉時 Windows 會把焦點交給別的視窗。
  2. 收到請求時記住當下的前景視窗（安裝程式），結束前把焦點還給它（`hand_back`，放回做完時一次、淡出播完再一次）。焦點有回去，但使用者還是看到「A 在還原那一刻跳上來」。
  3. 記錄顯示跳上來的是**替身**：解鎖一開始替身被設成永遠在最上層（`keep_on_top`，為了蓋住被叫到前面的真視窗），在安裝程式前面停到淡出，約 0.5 秒。改成真視窗不叫到前面時替身也不拉上去。
  4. 第 2 步當時還把 A 排到安裝程式正後面。使用者鎖完 A 又切去別的程式時，A 會被從那些視窗底下抽到第二層，看起來還是「被拉上來」。**最後做法：A 還藏著時先排到替身正下方**（`window_info::place_below`，藏著的視窗也能排，不啟用地顯示出來就在那裡），回到替身原本那一層，不動其他視窗的前後；焦點一樣還給安裝程式。使用者確認「這次沒有被拉上來」，結束時記錄裡 A 在 Claude、瀏覽器後面（那輪記錄工具參數傳錯，關鍵那幾秒沒記到）。
  - `foreground-trace.ps1` 用 `-File` 時 `-Watch a,b` 不會拆成陣列，要用 `-Command "& 'tools/foreground-trace.ps1' -Watch a,'b*'"`。
  - 安裝程式關掉之後焦點交給 A 是 Windows 正常行為（排在下一個的視窗），不用管。
  - 測這種改動要跑兩輪：負責解鎖的是**正在跑的那個 Haze**，新程式要先裝上去一輪才測得到（第一次漏了這點，白跑一輪）。
- **「從設定按解除安裝沒反應」是 Windows 設定卡住，不是 Haze 的問題**（2026-12-03 使用者回報，查清楚了）：
  - 監看行程：在設定按解除安裝時，`unins000.exe` 完全沒被叫起來，Haze 關著也一樣。
  - Haze 的解除安裝登錄值跟 VS Code（同樣是 Inno Setup、裝在 HKCU）寫法一樣，沒有少什麼。
  - 當時的設定程式（`SystemSettings.exe`）從前一天就開著沒關；**把設定完全關掉重開**之後就能叫起解除安裝，控制台的 `appwiz.cpl` 也可以。
  - 當時 VS Code 的自動更新安裝程式也一直卡在背景，但重開設定後在它還在跑的情況下照樣能解除安裝，所以跟它無關。
  - 使用者回報「解除安裝沒反應」時，先請對方關掉設定重開、或改用控制台的「程式和功能」。
  - 這次順便把「Haze 在跑時請它自己結束」做起來（上一項），不然 Haze 開著時一樣會卡住、只跳 Inno 的陽春訊息。
- **Haze 當機後沒再開、直接解除安裝，藏著的視窗也要放回來**（2026-12-04 使用者想到的情況）：
  - 原本只有 Haze 啟動時才會讀鎖定紀錄、把視窗放回來（ADR-0012）。當機後沒再開就解除安裝，視窗會一直藏著，只能重開機或從工作管理員關掉那個程式（沒存的東西就沒了）；解除安裝時選刪資料的話，連紀錄都沒了，重裝也救不回來。
  - 修法：`Haze.exe --recover-only`（`src/app.rs` 的 `RECOVER_ONLY_ARG`）只做啟動時那段當機還原就結束，不開畫面；已經有 Haze 在跑就什麼都不做。安全上沒有多開路：一般開 Haze 本來就會做同一件事。
  - 解除安裝：確定 Haze 沒在跑之後、刪檔案之前跑一次（`usAppMutexCheck`，在問要不要刪資料之前）。安裝／升級：複製完檔案之後跑一次（`ssPostInstall`），沒勾「啟動 Haze」也會放回來。
  - 只能跑「這次裝的」那一版 exe：舊版不認得這個參數，會整個開起來，安裝程式就會一直等它。所以安裝時不能在複製檔案之前用舊 exe 跑。
  - 0.1.1 以前裝的人，解除安裝程式是舊的、沒有這段；要等他們裝過 0.1.2 之後才有。
- **解除安裝時**：只在 `HKCU\...\Run` 的 `Haze` 指向這次安裝的位置時才刪（免得刪到免安裝版的）；`%APPDATA%\Haze` 用問的，預設不刪。
- **安裝檔介面只有英文**：Inno Setup 6 內建的語言沒有繁體中文（`Languages\` 裡沒有），非官方翻譯要另外下載，還沒做。
- **AppId 固定**（`{8B3F6C1E-...}`）：升級和解除安裝靠它認出同一個程式，不能改。

## 沒有簽章

- 沒有程式碼簽章，下載的人會看到 SmartScreen「Windows 已保護您的電腦」，要按「其他資訊 → 仍要執行」。README 有寫。
- 用什麼打包都一樣會跳，跟打包工具無關；下載的人多了，SmartScreen 的信譽會慢慢累積，警告可能變少（沒保證）。
- 之後的路：上架 Microsoft Store（微軟幫簽，ADR-0019），或買憑證／Azure Trusted Signing（要錢，個人在台灣能不能申請還沒查）。

## 版本號

- 照 [語意化版本](https://semver.org/lang/zh-TW/)：`0.x.y` 代表還在早期，可能有大改。
- 版本號只寫在 `Cargo.toml` 一個地方，腳本和安裝檔都從那裡讀。
- Git tag 用 `v<版本>`，例如 `v0.1.0`。
- **正式版或搶先版**（2026-12-03 使用者決定）：**真機測過安裝、解除安裝就發正式版**（`--latest`），不用等好幾版。
  `0.x` 的 0 本身就代表還在早期，搶先版的標籤只是重複講一次；而且 GitHub 的「最新版本」和 `/releases/latest` 連結只認正式版。
  搶先版只留給還沒測過、想先給人試的版本。v0.1.0 是搶先版（當時安裝流程還沒真機測），v0.1.1 起是正式版。

## CI（自動化流程）

2026-12-03 倉庫公開後加上（私人期間不加：私人倉庫每月免費 2000 分鐘、Windows 機器算 2 倍，這個專案 commit 很頻繁會用完；公開倉庫不用錢）。

| 流程 | 什麼時候跑 | 做什麼 |
|---|---|---|
| `.github/workflows/ci.yml` | 推上 `main`、發 PR（只改 `*.md`、`docs/`、`experiments/`、`.claude/`、`LICENSE` 不跑） | Windows、Rust 1.93、`cargo test --locked`（也會編 examples） |
| `.github/workflows/release.yml` | 推 `v*` 標籤；也可以在 Actions 頁籤手動跑 | 跑 `tools/build-release.ps1` 打包 → 附建置來源證明 → 建**草稿** Release 放三個檔。手動跑時只打包、檔案放在那次執行的附件，不附證明、不建 Release |

- **建置來源證明**（`actions/attest-build-provenance`）：下載的人用 `gh attestation verify <檔案> --repo lx-kvn/Haze` 確認檔案是 GitHub 從這個倉庫的程式碼編出來的。沒有簽章的情況下，這是不用錢就能提高信任的方法。README 有寫（從 0.1.2 起）。
- **草稿**：讓使用者先拿 CI 打包的安裝檔真機測，測過再寫說明、發布（`gh release edit --draft=false --latest`）。已經發布的版本，CI 不會覆蓋它的檔案。
- **標籤要跟 `Cargo.toml` 的版本一致**，不一致 CI 直接失敗，免得發出版本號錯的檔案。
- Rust 固定 1.93，跟本機一樣（CLAUDE.md）。
- 第一次跑（2026-12-03，沒有快取）：測試約 9 分鐘、打包約 13 分鐘。GitHub 的機器上沒有 Inno Setup 時用 `choco install innosetup` 裝。
- **為什麼每次都要 8～10 分鐘**（2026-12-04 查）：快取沒用到，每次都從零編。
  - 快取有存（每次約 500 MB），但 `Swatinem/rust-cache` 的快取名稱裡有「機器上所有 Rust 版本」的指紋。
    GitHub 的 Windows 機器內建一份最新版 Rust（當時 1.100.1），GitHub 一更新機器映像，那份 Rust 就變，指紋跟著變：
    12-03 是 `c1fed631`、12-04 變成 `613c52d1`，舊快取就對不上（log：`No cache found`）。我們實際用的 1.93.1 兩次都一樣。
  - **已修（2026-12-04）**：`add-rust-environment-hash-key: false`、`prefix-key: v1-rust-1.93`；測試關掉除錯資訊（`CARGO_PROFILE_DEV_DEBUG=0`），快取從 526 MB 降到 420 MB。
  - 坑：關掉環境指紋後，rust-cache 也不會自動加 `Cargo.lock` 的指紋；GitHub 的快取存了不能覆寫，不加的話相依套件更新後還是一直用舊的。
    所以自己加 `key: ${{ hashFiles('Cargo.lock') }}`。這個指紋放在名字中間，`Cargo.lock` 一變就完全對不上、從零編一次（約 11 分鐘）；平常沒變就完全對上。
  - 實測：同一份程式碼重跑，整個流程約 1.5 分鐘（下載快取 32 秒、`cargo test` 40 秒），原本約 10 分鐘。
    改了 Haze 自己的程式碼時要重編 Haze 和連結，估計 2～3 分鐘，還沒實測。
  - Rust 版本要改時：`prefix-key` 裡的 `1.93` 跟 `toolchain` 一起改（兩個 workflow 都要）。
  - 不能在倉庫放 `rust-toolchain.toml` 來固定版本：本機也會照它走，可能自動下載別的 1.93.x，CLAUDE.md 規定不能動使用者的 Rust。
- `installer/haze.iss` 存成帶 BOM 的 UTF-8：裡面有中文（註解、log 訊息），GitHub 的機器是英文語系，不帶 BOM 可能被當成別的編碼讀。
  （使用者上一個專案 mac-style-windows-installer 的 CI 就踩過英文語系讀中文的坑。）

## v0.2.0 實測（2026-12-06，使用者真機）

- 第一次走完 CI 標籤那條路：打標籤 → GitHub 打包、附來源證明、建草稿 → 下載後 `gh attestation verify` 通過、`SHA256SUMS.txt` 對得上。
- 測試版 Haze 開著時不顯示畫面跑安裝檔：Haze 跳驗證視窗，使用者驗證通過（原本要按取消，沒按到），Haze 自己結束、安裝程式接著把 0.2.0 裝進真的安裝資料夾、結束代碼 0。
  按取消要停下來那條這次沒測，12-04 測過、安裝程式之後沒改。
- 從開始選單開 0.2.0：使用者真的資料是 0.1.x 舊格式密碼，有跳「更新主密碼」，改成數字正常。
- 鎖一個視窗再解開：正常。
- Haze 開著時從設定解除安裝（驗證、取消、重試）：正常，之後裝回來。

## v0.1.1 實測（2026-12-03，使用者真機）

- 0.1.0 在跑時不顯示畫面安裝 0.1.1：結束代碼 7、log 寫「收不到結束請求（舊版？）」、已安裝的檔案沒被動。
- 使用者先從系統匣結束 0.1.0，再裝 0.1.1：正常。
- 0.1.1 開著時從設定解除安裝，按「是」之後：
  - Haze 的驗證視窗**自己跳到最前面**。
  - 在驗證視窗按取消 → 跳出「Haze is still running…」的「重試／取消」說明。
  - 重試、驗證通過 → 被鎖的視窗回來、Haze 結束、解除安裝完成。
- 解除安裝後：安裝資料夾、解除安裝登錄、開始選單捷徑、開機自動啟動都清掉；選了保留設定，`%APPDATA%\Haze` 還在。
- 留下 `%TEMP%\is-XXXX-uninstall.tmp`：Inno Setup 自己的暫存，下次有 Inno 解除安裝程式執行時會清掉，不用管。

## v0.1.0 實測（2026-12-03）

- `cargo test --release` 170 個通過。
- exe 沒依賴 VCRUNTIME140.dll（腳本檢查）。
- **Haze 在跑時安裝檔會拒絕**：不顯示畫面安裝，結束代碼 1，log 寫「Setup has detected that Haze is currently running」，沒有裝任何東西，原本的 Haze 還在跑。

## 還沒做、還沒驗證

- 安裝檔在 Windows 10 上裝裝看。
- 升級時 Haze 開著，2026-12-04 真機全部通過（使用者操作，先鎖測試視窗 A）：
  - 0.1.1 開著裝新安裝檔一次、修好的 Haze 開著再裝五輪：都沒卡住，驗證後 A 回來、安裝完成、新版自己重開，請求到裝完 3～7 秒。
  - 在驗證視窗按取消：安裝程式停在「準備安裝」頁顯示說明，A 還鎖著、Haze 沒結束；按上一步、下一步重試會再跳驗證視窗（連試三次都對）。
  - 等待時按安裝程式的「取消」和右上角 X：都沒反應（照設計）。
  - 解除安裝（新腳本）：驗證後 A 回來、Haze 結束、檔案刪掉；資料夾問題按 No，`%APPDATA%\Haze` 的主密碼、設定都留著，重裝後直接沿用。
- 當機後直接解除安裝，2026-12-04 真機通過（使用者操作）：先裝新安裝檔把新版換上去 → 鎖 A → Claude 強制結束 Haze（確認 A 看不見、透明度 0、紀錄還在）→ 從設定解除安裝（沒跳驗證，資料選 No）→ A 回到原位、看得見，鎖定紀錄清掉。
  - 安裝／升級那條（`ssPostInstall`）同日也通過：裝好 → 鎖 A → 強制結束 Haze（A 藏著）→ 直接再裝一次、最後不勾「啟動 Haze」→ A 回到原位、看得見，紀錄清掉，Haze 沒被開起來。
- 「Haze 開著時再裝一次」要不要寫進 `docs/manual-test-checklist.md`：每次發版都跑一輪。
- 安裝檔的繁體中文介面。
- 贊助連結（`.github/FUNDING.yml`、README）：等使用者開好帳號。
