//! 畫面偵測：DXGI Desktop Duplication。
//!
//! AcquireNextFrame 只有在桌面真的更新時才回來，所以每一個合成出來的畫面格都看得到。
//! 每一格只把 target 視窗的「內容區」那一塊（實驗自己的視窗範圍）複製到 CPU，
//! 用格點取樣檢查是不是洋紅；**從頭到尾都不會讀、也不會存整個螢幕**。

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use windows::Win32::Foundation::{HMODULE, RECT};
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_UNKNOWN;
use windows::Win32::Graphics::Direct3D11::{
    D3D11_BOX, D3D11_CPU_ACCESS_READ, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_MAP_READ,
    D3D11_MAPPED_SUBRESOURCE, D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC, D3D11_USAGE_STAGING,
    D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11Texture2D,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_MODE_ROTATION_IDENTITY, DXGI_MODE_ROTATION_UNSPECIFIED,
    DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, DXGI_ERROR_WAIT_TIMEOUT, DXGI_OUTDUPL_FRAME_INFO, IDXGIAdapter1,
    IDXGIFactory1, IDXGIOutput1, IDXGIOutput5, IDXGIOutputDuplication, IDXGIResource,
};
use windows::core::{Interface, Result};

use crate::common::qpc;

/// 取樣格距（像素）。800×500 大約 1500 個取樣點。
const SAMPLE_STEP: usize = 12;
/// 至少這麼多個取樣點是洋紅，才算「這一格有露出」。
pub const MIN_MAGENTA_SAMPLES: u32 = 4;

#[derive(Clone, Copy, Debug)]
pub struct FrameRec {
    /// AcquireNextFrame 回來時的 QPC。
    pub acquire_qpc: i64,
    /// DXGI_OUTDUPL_FRAME_INFO.LastPresentTime（也是 QPC）。
    pub present_qpc: i64,
    /// 兩次 Acquire 之間累積了幾格（>1 代表有格沒看到）。
    pub accumulated: u32,
    pub magenta: u32,
    pub samples: u32,
    /// 這格取樣點裡最濃的洋紅程度 0～255（約等於洋紅的不透明度 × 255）。
    pub peak: u8,
}

impl FrameRec {
    /// 這一格的時間：優先用 LastPresentTime。
    pub fn ts(&self) -> i64 {
        if self.present_qpc != 0 {
            self.present_qpc
        } else {
            self.acquire_qpc
        }
    }
}

pub struct SavedFrame {
    pub label: String,
    pub ts: i64,
    pub width: u32,
    pub height: u32,
    /// RGB，每像素 3 bytes，只有 target 內容區。
    pub rgb: Vec<u8>,
}

#[derive(Default, Clone)]
pub struct CaptureInfo {
    pub output: String,
    pub output_rect: (i32, i32, i32, i32),
    pub region_in_output: (u32, u32, u32, u32),
    pub api: String,
    pub notes: Vec<String>,
}

pub struct Shared {
    pub stop: AtomicBool,
    pub frames: Mutex<Vec<FrameRec>>,
    /// 有值的時候，有洋紅的畫面格要存成 PNG（標籤用在檔名）。
    pub save_label: Mutex<Option<String>>,
    pub save_per_label: u32,
    pub save_total_max: u32,
    pub saved_total: AtomicU32,
    pub pending: Mutex<Vec<SavedFrame>>,
    pub info: Mutex<CaptureInfo>,
    pub rebuilds: AtomicU32,
    pub frames_total: AtomicU64,
    pub ready: AtomicBool,
}

impl Shared {
    pub fn new(save_per_label: u32, save_total_max: u32) -> Arc<Shared> {
        Arc::new(Shared {
            stop: AtomicBool::new(false),
            frames: Mutex::new(Vec::new()),
            save_label: Mutex::new(None),
            save_per_label,
            save_total_max,
            saved_total: AtomicU32::new(0),
            pending: Mutex::new(Vec::new()),
            info: Mutex::new(CaptureInfo::default()),
            rebuilds: AtomicU32::new(0),
            frames_total: AtomicU64::new(0),
            ready: AtomicBool::new(false),
        })
    }

    fn note(&self, s: String) {
        let mut info = lock(&self.info);
        if info.notes.len() < 50 {
            info.notes.push(s);
        }
    }
}

pub fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// region：要檢查的範圍（桌面座標、實體像素）。
pub fn spawn(shared: Arc<Shared>, region: RECT) -> JoinHandle<()> {
    std::thread::spawn(move || {
        while !shared.stop.load(Ordering::Relaxed) {
            match Dup::new(&shared, region) {
                Ok(mut d) => {
                    shared.ready.store(true, Ordering::Relaxed);
                    if let Err(e) = d.pump(&shared) {
                        // DXGI_ERROR_ACCESS_LOST（切換桌面、UAC、全螢幕、改解析度）等：重建。
                        shared.note(format!("pump 錯誤 {:#010x}，重建", e.code().0));
                        shared.rebuilds.fetch_add(1, Ordering::Relaxed);
                        std::thread::sleep(Duration::from_millis(50));
                    }
                }
                Err(e) => {
                    shared.note(format!(
                        "建立 Desktop Duplication 失敗 {:#010x} {}",
                        e.code().0,
                        e.message()
                    ));
                    shared.rebuilds.fetch_add(1, Ordering::Relaxed);
                    std::thread::sleep(Duration::from_millis(500));
                }
            }
        }
    })
}

struct Dup {
    _device: ID3D11Device,
    ctx: ID3D11DeviceContext,
    dup: IDXGIOutputDuplication,
    staging: ID3D11Texture2D,
    bx: D3D11_BOX,
    w: u32,
    h: u32,
    last_label: Option<String>,
    label_count: u32,
}

impl Dup {
    fn new(shared: &Shared, region: RECT) -> Result<Dup> {
        unsafe {
            let factory: IDXGIFactory1 = CreateDXGIFactory1()?;
            let cx = (region.left + region.right) / 2;
            let cy = (region.top + region.bottom) / 2;
            let mut found = None;
            let mut ai = 0;
            'outer: while let Ok(adapter) = factory.EnumAdapters1(ai) {
                let adapter: IDXGIAdapter1 = adapter;
                let mut oi = 0;
                while let Ok(output) = adapter.EnumOutputs(oi) {
                    let desc = output.GetDesc()?;
                    let r = desc.DesktopCoordinates;
                    if desc.AttachedToDesktop.as_bool()
                        && cx >= r.left
                        && cx < r.right
                        && cy >= r.top
                        && cy < r.bottom
                    {
                        found = Some((adapter.clone(), output, desc));
                        break 'outer;
                    }
                    oi += 1;
                }
                ai += 1;
            }
            let Some((adapter, output, desc)) = found else {
                return Err(windows::core::Error::new(
                    windows::Win32::Foundation::E_FAIL,
                    "找不到包含 target 視窗的螢幕",
                ));
            };

            let mut device = None;
            let mut ctx = None;
            D3D11CreateDevice(
                &adapter,
                D3D_DRIVER_TYPE_UNKNOWN,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut ctx),
            )?;
            let device = device.unwrap();
            let ctx = ctx.unwrap();

            // 先試 DuplicateOutput1（per-monitor DPI aware V2 才能用，HDR 時系統會幫忙轉成 BGRA8），
            // 不行再退回 DuplicateOutput。
            let (dup, api) = match output.cast::<IDXGIOutput5>() {
                Ok(o5) => match o5.DuplicateOutput1(&device, 0, &[DXGI_FORMAT_B8G8R8A8_UNORM]) {
                    Ok(d) => (d, "DuplicateOutput1".to_string()),
                    Err(e) => {
                        let o1: IDXGIOutput1 = output.cast()?;
                        (
                            o1.DuplicateOutput(&device)?,
                            format!(
                                "DuplicateOutput（DuplicateOutput1 失敗 {:#010x}）",
                                e.code().0
                            ),
                        )
                    }
                },
                Err(_) => {
                    let o1: IDXGIOutput1 = output.cast()?;
                    (o1.DuplicateOutput(&device)?, "DuplicateOutput".to_string())
                }
            };
            let dd = dup.GetDesc();

            let r = desc.DesktopCoordinates;
            let left = (region.left.max(r.left) - r.left) as u32;
            let top = (region.top.max(r.top) - r.top) as u32;
            let right = (region.right.min(r.right) - r.left) as u32;
            let bottom = (region.bottom.min(r.bottom) - r.top) as u32;
            let w = right.saturating_sub(left).max(1);
            let h = bottom.saturating_sub(top).max(1);

            {
                let mut info = lock(&shared.info);
                let name_len = desc.DeviceName.iter().position(|&c| c == 0).unwrap_or(32);
                info.output = String::from_utf16_lossy(&desc.DeviceName[..name_len]);
                info.output_rect = (r.left, r.top, r.right, r.bottom);
                info.region_in_output = (left, top, w, h);
                info.api = api;
                if dd.ModeDesc.Format != DXGI_FORMAT_B8G8R8A8_UNORM {
                    info.notes.push(format!(
                        "桌面格式不是 BGRA8：{:?}，顏色判斷可能不準",
                        dd.ModeDesc.Format
                    ));
                }
                if desc.Rotation != DXGI_MODE_ROTATION_IDENTITY
                    && desc.Rotation != DXGI_MODE_ROTATION_UNSPECIFIED
                {
                    info.notes.push(format!(
                        "螢幕有旋轉 {:?}，本實驗沒處理旋轉，座標會錯",
                        desc.Rotation
                    ));
                }
            }

            let td = D3D11_TEXTURE2D_DESC {
                Width: w,
                Height: h,
                MipLevels: 1,
                ArraySize: 1,
                Format: dd.ModeDesc.Format,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                Usage: D3D11_USAGE_STAGING,
                BindFlags: 0,
                CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
                MiscFlags: 0,
            };
            let mut staging = None;
            device.CreateTexture2D(&td, None, Some(&mut staging))?;

            Ok(Dup {
                _device: device,
                ctx,
                dup,
                staging: staging.unwrap(),
                bx: D3D11_BOX {
                    left,
                    top,
                    front: 0,
                    right: left + w,
                    bottom: top + h,
                    back: 1,
                },
                w,
                h,
                last_label: None,
                label_count: 0,
            })
        }
    }

    fn pump(&mut self, shared: &Shared) -> Result<()> {
        loop {
            if shared.stop.load(Ordering::Relaxed) {
                return Ok(());
            }
            let mut fi = DXGI_OUTDUPL_FRAME_INFO::default();
            let mut res: Option<IDXGIResource> = None;
            match unsafe { self.dup.AcquireNextFrame(100, &mut fi, &mut res) } {
                Ok(()) => {}
                Err(e) if e.code() == DXGI_ERROR_WAIT_TIMEOUT => continue,
                Err(e) => return Err(e),
            }
            let acquire = qpc();
            let r = if fi.LastPresentTime != 0 {
                // LastPresentTime == 0 代表只有滑鼠游標動，桌面影像沒變，跳過。
                self.inspect(
                    shared,
                    res,
                    acquire,
                    fi.LastPresentTime,
                    fi.AccumulatedFrames,
                )
            } else {
                Ok(())
            };
            unsafe {
                let _ = self.dup.ReleaseFrame();
            }
            r?;
        }
    }

    fn inspect(
        &mut self,
        shared: &Shared,
        res: Option<IDXGIResource>,
        acquire: i64,
        present: i64,
        accumulated: u32,
    ) -> Result<()> {
        let Some(res) = res else { return Ok(()) };
        let tex: ID3D11Texture2D = res.cast()?;
        let label = lock(&shared.save_label).clone();
        if label != self.last_label {
            self.last_label = label.clone();
            self.label_count = 0;
        }
        unsafe {
            self.ctx
                .CopySubresourceRegion(&self.staging, 0, 0, 0, 0, &tex, 0, Some(&self.bx));
            let mut m = D3D11_MAPPED_SUBRESOURCE::default();
            self.ctx
                .Map(&self.staging, 0, D3D11_MAP_READ, 0, Some(&mut m))?;
            let pitch = m.RowPitch as usize;
            let (w, h) = (self.w as usize, self.h as usize);
            let data = std::slice::from_raw_parts(m.pData as *const u8, pitch * h);

            let mut magenta = 0u32;
            let mut samples = 0u32;
            let mut peak = 0i32;
            let mut y = SAMPLE_STEP / 2;
            while y < h {
                let mut x = SAMPLE_STEP / 2;
                while x < w {
                    let p = y * pitch + x * 4;
                    let (b, g, r) = (data[p] as i32, data[p + 1] as i32, data[p + 2] as i32);
                    samples += 1;
                    if is_magentaish(r, g, b) {
                        magenta += 1;
                        peak = peak.max((r - g).min(b - g).clamp(0, 255));
                    }
                    x += SAMPLE_STEP;
                }
                y += SAMPLE_STEP;
            }

            let mut saved = None;
            if magenta >= MIN_MAGENTA_SAMPLES
                && let Some(lbl) = &label
                && self.label_count < shared.save_per_label
                && shared.saved_total.load(Ordering::Relaxed) < shared.save_total_max
            {
                let mut rgb = Vec::with_capacity(w * h * 3);
                for row in 0..h {
                    let line = &data[row * pitch..row * pitch + w * 4];
                    for px in line.chunks_exact(4) {
                        rgb.extend_from_slice(&[px[2], px[1], px[0]]);
                    }
                }
                self.label_count += 1;
                shared.saved_total.fetch_add(1, Ordering::Relaxed);
                saved = Some(SavedFrame {
                    label: lbl.clone(),
                    ts: present,
                    width: self.w,
                    height: self.h,
                    rgb,
                });
            }
            self.ctx.Unmap(&self.staging, 0);

            lock(&shared.frames).push(FrameRec {
                acquire_qpc: acquire,
                present_qpc: present,
                accumulated,
                magenta,
                samples,
                peak: peak as u8,
            });
            shared.frames_total.fetch_add(1, Ordering::Relaxed);
            if let Some(s) = saved {
                lock(&shared.pending).push(s);
            }
        }
        Ok(())
    }
}

/// 洋紅或「洋紅半透明疊在灰色背景上」（淡入淡出動畫）都算。
/// 背景是 watcher 自己畫的中性灰（R=G=B），不會誤判。
fn is_magentaish(r: i32, g: i32, b: i32) -> bool {
    r - g >= 40 && b - g >= 40 && (r - b).abs() <= 50
}

pub fn write_png(path: &std::path::Path, f: &SavedFrame) -> std::io::Result<()> {
    let file = std::fs::File::create(path)?;
    let mut enc = png::Encoder::new(std::io::BufWriter::new(file), f.width, f.height);
    enc.set_color(png::ColorType::Rgb);
    enc.set_depth(png::BitDepth::Eight);
    let mut wr = enc.write_header().map_err(std::io::Error::other)?;
    wr.write_image_data(&f.rgb).map_err(std::io::Error::other)?;
    Ok(())
}
