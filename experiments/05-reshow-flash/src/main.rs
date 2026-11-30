//! 實驗 05：被藏起來的視窗被自己的程式叫回來時，會不會在螢幕上閃一下。
//!
//! 一個 exe 兩種角色：
//! - `haze-exp05 target ...`：模擬「被鎖的程式」，開一個洋紅色、寫著 SECRET 的視窗，
//!   收到 watcher 的指令就用指定方式把自己叫回來，並把呼叫當下的 QPC 印到 stdout。
//! - `haze-exp05 [watcher] ...`：模擬 Haze，啟動 target、藏起來、用 SetWinEventHook
//!   等它被叫回來再藏回去；同時用 DXGI Desktop Duplication 逐格檢查螢幕上有沒有露出洋紅。

mod capture;
mod common;
mod target;
mod watcher;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("target") => target::run(&args[1..]),
        Some("watcher") => watcher::run(&args[1..]),
        Some("-h") | Some("--help") | Some("help") => print_help(),
        _ => watcher::run(&args),
    }
}

fn print_help() {
    println!(
        "haze-exp05 [watcher] [選項]\n\
         \x20 --rounds N          每個組合跑幾輪（預設 20）\n\
         \x20 --modes a,b,...     對策：plain,offscreen,transparent,offscreen_transparent,cloak,notransition（預設全部）\n\
         \x20 --methods a,b,...   叫回方式：show,restore,shownormal_fg,setwindowpos（預設全部）\n\
         \x20 --settle-ms N       每輪藏好之後等多久才叫回來（預設 400）\n\
         \x20 --observe-ms N      叫回之後觀察多久（預設 800）\n\
         \x20 --png-max N         plain 模式最多存幾張有洋紅的畫面格（預設 30）\n\
         \x20 --png-per-round N   每輪最多存幾張（預設 4）\n\
         \x20 --out DIR           輸出資料夾（預設 exe 旁邊找不到就用目前資料夾下的 results）\n\
         \x20 --x --y --w --h     target 視窗位置大小（實體像素，預設 200,200,800,500）"
    );
}
