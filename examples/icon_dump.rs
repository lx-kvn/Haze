//! 把某個執行檔的圖示用 Haze 的方式抓出來，存成 PNG，看抓到的樣子對不對。
//! 用法：cargo run --example icon_dump -- <exe 路徑> <輸出資料夾>
//! 會存 16、20、24、32、48、64 各一張（`icon-<尺寸>.png`）。

use std::fs::File;
use std::io::BufWriter;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let exe = args.get(1).expect("要給 exe 路徑");
    let out = args.get(2).map(String::as_str).unwrap_or(".");
    for size in [16u32, 20, 24, 32, 48, 64] {
        // 第三個參數給視窗代碼（十進位）就改抓那個視窗自己的圖示（原始標題模式用的那條路）
        let img = match args.get(3).and_then(|h| h.parse::<isize>().ok()) {
            Some(h) => haze::win::appinfo::window_icon(haze::model::Hwnd(h), size),
            None => haze::win::appinfo::icon(exe, size),
        };
        let Some(img) = img else {
            println!("{size}: 抓不到");
            continue;
        };
        let path = format!("{out}/icon-{size}.png");
        let mut enc = png::Encoder::new(BufWriter::new(File::create(&path).unwrap()), img.width, img.height);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        enc.write_header().unwrap().write_image_data(&img.pixels).unwrap();
        println!("{size}: {path}");
    }
}
