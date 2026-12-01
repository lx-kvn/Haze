//! Haze：按快捷鍵把焦點中的視窗鎖起來。見 CLAUDE.md、docs/architecture.md。
#![windows_subsystem = "windows"]
// 骨架階段：各模組還在分頭寫，先不管沒用到的警告。整合完再拿掉。
#![allow(dead_code, unused_imports, unused_variables)]

mod logic;
mod model;
mod ui;
mod win;

fn main() {
    // 整合階段由 app.rs 接手。
}
