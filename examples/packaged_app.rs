//! 看商店程式在開始功能表裡的名稱和圖示（`appinfo::packaged_app_name`／`packaged_app_icon`）抓不抓得到。
//! 用法：cargo run --example packaged_app -- <pid> [輸出資料夾]
//! 有輸出資料夾就把開始功能表給的圖示存成 `packaged-<pid>.png`。

use std::fs::File;
use std::io::BufWriter;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let pid: u32 = args.get(1).and_then(|s| s.parse().ok()).expect("要給 pid");
    // 環境變數 HAZE_MTA=1：先把這條執行緒開成多執行緒 COM，模擬呼叫端已經開過別種 COM
    if std::env::var("HAZE_MTA").is_ok() {
        let hr = unsafe { windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_MULTITHREADED) };
        println!("先開多執行緒 COM：{hr:?}");
    }
    let Some(name) = haze::win::appinfo::packaged_app_name(pid) else {
        println!("{pid}：不是商店程式，或查不到");
        return;
    };
    let icon = haze::win::appinfo::packaged_app_icon(pid, 64);
    println!("{pid}：{name}，開始功能表圖示 {}", icon.as_ref().map(|i| format!("{}x{}", i.width, i.height)).unwrap_or("沒有".into()));
    if let (Some(img), Some(out)) = (icon, args.get(2)) {
        let path = format!("{out}/packaged-{pid}.png");
        let mut enc = png::Encoder::new(BufWriter::new(File::create(&path).unwrap()), img.width, img.height);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        enc.write_header().unwrap().write_image_data(&img.pixels).unwrap();
        println!("存到 {path}");
    }
}
