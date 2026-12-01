//! 各模組共用的資料型別。用詞以 CONTEXT.md 為準。
//!
//! 這裡只放「大家都要認得」的型別。改這個檔案要很小心：所有模組都依賴它。

use serde::{Deserialize, Serialize};

/// 視窗代碼。用 isize 存，才能跨執行緒傳、存進 JSON。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Hwnd(pub isize);

impl Hwnd {
    pub fn to_win(self) -> windows::Win32::Foundation::HWND {
        windows::Win32::Foundation::HWND(self.0 as *mut core::ffi::c_void)
    }
    pub fn from_win(h: windows::Win32::Foundation::HWND) -> Self {
        Hwnd(h.0 as isize)
    }
}

/// 遮罩樣式（ADR-0017）。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum VeilStyle {
    #[default]
    Frosted,
    Solid,
}

/// 聲音策略（ADR-0005）。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum AudioPolicy {
    Mute,
    #[default]
    Ignore,
}

/// 標題顯示（ADR-0010）。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum TitleDisclosure {
    #[default]
    AppName,
    OriginalTitle,
    Locked,
}

/// 上鎖設定：一次上鎖要套用的整組設定（ADR-0006）。上鎖時記進鎖定清單，之後改設定不影響已鎖的視窗。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct LockProfile {
    pub veil: VeilStyle,
    pub audio: AudioPolicy,
    pub title: TitleDisclosure,
}

/// 系統深淺色。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum ColorScheme {
    #[default]
    Light,
    Dark,
}

/// 顏色，0xRRGGBB 加透明度。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rgba {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

impl Rgba {
    pub const fn hex(rgb: u32, a: u8) -> Self {
        Rgba { r: (rgb >> 16) as u8, g: (rgb >> 8) as u8, b: rgb as u8, a }
    }
}

/// 遮罩顏色（ADR-0017），淺深兩組都可自訂。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct VeilColors {
    pub solid_light: Rgba,
    pub solid_dark: Rgba,
    /// 霧化時疊在模糊底圖上的半透明色
    pub frost_tint_light: Rgba,
    pub frost_tint_dark: Rgba,
}

impl Default for VeilColors {
    fn default() -> Self {
        VeilColors {
            solid_light: Rgba::hex(0xF2F2F7, 255),
            solid_dark: Rgba::hex(0x1C1C1E, 255),
            // 透明度是估的，ADR-0017 說要實際看效果再調
            frost_tint_light: Rgba::hex(0xFFFFFF, 140),
            frost_tint_dark: Rgba::hex(0x2C2C2E, 160),
        }
    }
}

/// 一張 RGBA8 圖（每像素 4 bytes，R G B A 順序，未預乘），列與列之間沒有間隙。
/// 用在：上鎖時拍的畫面、模糊後的底圖、程式圖示。
#[derive(Clone, Debug, Default)]
pub struct RgbaImage {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
}

/// 視窗的顯示狀態。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum ShowState {
    #[default]
    Normal,
    Maximized,
    Minimized,
}

/// 視窗位置與大小（螢幕實體像素）。最大化／最小化時，rect 是「還原後」的位置。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct Placement {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
    pub state: ShowState,
}

/// 快捷鍵（ADR-0014）。modifiers 用 Win32 的 MOD_* 位元，vk 是虛擬鍵碼。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hotkey {
    pub modifiers: u32,
    pub vk: u32,
}

impl Hotkey {
    const MOD_ALT: u32 = 0x0001;
    const MOD_WIN: u32 = 0x0008;
    /// Win+Alt+L
    pub const DEFAULT_LOCK: Hotkey = Hotkey { modifiers: Self::MOD_WIN | Self::MOD_ALT, vk: 0x4C };
    /// Win+Alt+U
    pub const DEFAULT_UNLOCK_ALL: Hotkey = Hotkey { modifiers: Self::MOD_WIN | Self::MOD_ALT, vk: 0x55 };
}

/// 程式層級的靜音紀錄（ADR-0005、0012）。存進鎖定清單，當機重開時拿來恢復聲音。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MuteRecord {
    /// 視窗所屬的程式（根程式）
    pub root_pid: u32,
    pub exe_path: String,
    /// 被 Haze 靜音的出聲程式與它們「第一次看到時」原本是否靜音
    pub muted: Vec<MutedProcess>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MutedProcess {
    pub pid: u32,
    pub exe_path: String,
    pub originally_muted: bool,
}

/// 上鎖前的延伸樣式與透明度，解鎖（或當機還原）時要放回去（ADR-0002、0012）。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct HiddenState {
    pub original_ex_style: u32,
    pub original_layered: bool,
    /// 原本就有 WS_EX_LAYERED 且是用透明度（LWA_ALPHA）時的值。
    /// 原本就是 layered 但讀不到透明度（用 UpdateLayeredWindow 畫的）或有用顏色鍵時是 None，
    /// 這種視窗 Haze 不改它的透明度，免得把它的繪圖方式弄壞，只靠藏起來 + 守衛。
    pub original_alpha: Option<u8>,
}

/// 守衛替被鎖視窗藏起來的對話框（ADR-0002 最後一點）。要進存檔，當機重開時才能一起還原（B1）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PopupRecord {
    pub hwnd: Hwnd,
    pub state: HiddenState,
    /// 守衛是在它「看得見」的時候藏起來的，放回時要顯示回來。
    /// 只是建立時先設透明、還沒顯示過的（例如提示框）就只還原透明度。
    pub was_shown: bool,
}
