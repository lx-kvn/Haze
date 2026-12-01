# 實驗 08：用 Windows 帳號密碼確認本人

- 日期：2026-12-01
- 環境：Windows 11 Pro 10.0.26300，Rust 1.93.0，`windows` crate 0.62.2；使用者用微軟帳號登入，開著「僅允許使用 Windows Hello 登入」
- 編譯：`cargo build --release`（共用 target：`$env:CARGO_TARGET_DIR = 'D:\Github\Haze_專案\cargo-target-exp'`）
- exe：`D:\Github\Haze_專案\cargo-target-exp\release\haze-exp08.exe`

## 要確認什麼

拿掉救援碼之後（ADR-0011 改版），忘記 Haze 主密碼、電腦又沒有 Windows Hello 時，能不能改用「這台電腦的 Windows 帳號密碼」確認是本人：

1. 能不能叫出 Windows 自己的驗證視窗，讓使用者輸入帳號密碼，Haze 拿到「對／錯／取消」
2. Haze 能不能不碰密碼原文就完成驗證
3. 驗證視窗會不會被永遠在最上層的替身擋住
4. 「使用其他帳號」能打任何帳號，Haze 認不認得出通過的是不是目前登入的人

## 做法

`haze-exp08 --prompt` 開一個永遠在最上層的黑色「替身模擬」視窗（1000×650），再用 `CredUIPromptForWindowsCredentialsW` 叫出驗證視窗（`CREDUIWIN_ENUMERATE_CURRENT_USER`，父視窗是替身）。拿到驗證視窗打包好的憑證後用兩種方式驗：

| 方式 | 做法 | 碰不碰密碼原文 |
|---|---|---|
| `lsa` | `LsaConnectUntrusted` → `LsaLogonUser`（Interactive），直接把打包資料交給系統驗 | 不碰 |
| `logon` | `CredUnPackAuthenticationBufferW` 拆出帳號密碼 → `LogonUserW` | 會拆出來（用完立刻清 0） |

`lsa` 通過後拿驗證得到的 token 跟自己程式的 token 比使用者 SID（`GetTokenInformation(TokenUser)` + `EqualSid`），確認是同一個人。

`--info` 只讀登錄檔：「僅允許 Windows Hello 登入」的設定值、有沒有綁微軟帳號。

記錄檔 `results/log.csv` 不寫帳號名稱、不寫密碼，也不寫密碼長度（長度只印在畫面上當診斷）。

## 結果

`--info`：`DevicePasswordLessBuildVersion = 2`，也就是開著「僅允許 Windows Hello 登入」。帳號鎖定門檻是「從不」，打錯幾次不會鎖帳號。

| 輪 | 使用者輸入 | 驗證視窗 | lsa | logon | 是本人 | 驗證耗時 |
|---|---|---|---|---|---|---|
| 1 | 其他帳號，帳號不完整，打 PIN | OK | 帳號或密碼錯 | 帳號或密碼錯 | — | 17 ms |
| 2 | 其他帳號，帳號不完整，打 PIN | OK | 帳號或密碼錯 | 帳號或密碼錯 | — | 3 ms |
| 3 | 其他帳號，完整 email，打 PIN | OK | 帳號或密碼錯 | 帳號或密碼錯 | — | 2090 ms |
| 4 | 其他帳號，完整 email，微軟帳號密碼 | OK | **成功** | **成功** | — | 41 ms |
| 5 | 同上 | OK | **成功** | 沒測 | **是** | 21 ms |
| 6 | 按取消 | 取消（1223） | — | — | — | — |
| 7 | 驗證視窗裡直接選目前帳號的 **PIN** | OK（資料 868 bytes） | **成功** | 沒測 | **是** | 67 ms |

六次驗證視窗都出現在最上層的替身前面，可以直接點、直接打字。

## 發現

1. **做得到**：Windows 驗證視窗 + `LsaLogonUser` 可以確認本人，對／錯／取消都分得清楚，Haze 完全不用碰密碼原文。帶替身的視窗代碼當父視窗，驗證視窗就會排在前面。
2. **開著「僅允許 Windows Hello 登入」時，驗證視窗不會出現「目前帳號的密碼」那格**，只給 PIN 和「使用其他帳號」。要用自己的帳號，只能在「其他帳號」打完整 email，Windows 會自己包成 `MicrosoftAccount\email`。不過這個開關要有 Hello 才打得開，所以真正會走到這條路的「沒有 Hello 的電腦」不會遇到這個情況。
3. **一定要比對是不是本人**：「使用其他帳號」能打任何帳號。同一台電腦的其他使用者打自己的帳號密碼也會驗證成功，所以要比對使用者 SID。
4. **驗證視窗裡選 PIN 也驗得過**（第 7 輪，2026-12-01 整合進 Haze 後使用者發現，再用這支程式補測）：驗證視窗給的是另一種憑證（868 bytes，打密碼時是 276 bytes），`LsaLogonUser` 照樣接受，也認得出是本人。所以這條路其實是「用登入 Windows 的任何方式確認」，PIN 或帳號密碼都行。
   但**把 PIN 打進「使用其他帳號」的密碼格驗不過**（第 1～3 輪），因為那格要的是帳號密碼。介面文字要分清楚這兩種。
5. 微軟帳號第一次驗證要問微軟伺服器（第 3 輪 2 秒），之後 20～40 ms。

## 沒驗證到的部分

- **真正沒有 Hello 的電腦**：這台有 PIN，也開著「僅允許 Windows Hello 登入」，看不到「目前帳號的密碼」那格直接出現的樣子。預期會出現，但沒親眼看過。
- **本機帳號**（不是微軟帳號）：沒測。
- **離線時的微軟帳號**：沒測。預期 Windows 會用快取的密碼驗，但沒驗證。
- **微軟帳號設成「無密碼」**：這種帳號根本沒有密碼，這條路就不存在，只能靠 Hello 或強制結束 Haze（ADR-0001、0012）。
- 「是本人」只測了正向（自己帳號 = true）；這台電腦沒有第二個使用者，沒測其他人的帳號會不會回 false。
