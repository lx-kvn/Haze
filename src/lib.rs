//! Haze 的程式本體。`main.rs` 只是薄薄一層進入點，examples 也透過這個 library 用各模組。
// 整合期間先不管沒用到的警告，整合完再拿掉。
#![allow(dead_code)]

pub mod app;
pub mod gate;
pub mod i18n;
pub mod log;
pub mod logic;
pub mod model;
pub mod ui;
pub mod win;
