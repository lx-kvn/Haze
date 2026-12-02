fn main() {
    // 介面語言（src/i18n.rs）：原文是繁體中文，其他語言的翻譯在 translations/<語言>/LC_MESSAGES/haze.po，編譯時打包進去。
    // 不分 context：同一句中文在每個畫面翻成同一句，Rust 端也查同一份 .po。
    let config = slint_build::CompilerConfiguration::new()
        .with_style("fluent".into())
        .with_bundled_translations("translations")
        .with_default_translation_context(slint_build::DefaultTranslationContext::None);
    slint_build::compile_with_config("ui/app.slint", config).expect("Slint 編譯失敗");

    embed_app_icon();
}

/// 把 assets/icon/haze.ico 塞進 Haze.exe，檔案總管、工作列、Alt+Tab 才會顯示 Haze 的圖示。
///
/// 這台電腦沒有 Windows SDK 的資源編譯器（rc.exe），所以自己產生編譯好的資源檔（.res），
/// 直接交給 MSVC 的連結器（它會收 .res 當輸入）。格式很單純：一個空的開頭項目，
/// 接著每個尺寸一筆 RT_ICON，最後一筆 RT_GROUP_ICON 當目錄。
/// 只加在 [[bin]]（Haze.exe），examples 不需要。
fn embed_app_icon() {
    const ICO: &str = "assets/icon/haze.ico";
    println!("cargo:rerun-if-changed={ICO}");
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() != Ok("msvc") {
        return;
    }
    let ico = std::fs::read(ICO).expect("讀不到 assets/icon/haze.ico（用 tools/make-icon.py 產生）");
    let u16_at = |i: usize| u16::from_le_bytes([ico[i], ico[i + 1]]);
    let u32_at = |i: usize| u32::from_le_bytes([ico[i], ico[i + 1], ico[i + 2], ico[i + 3]]);
    assert!(u16_at(2) == 1, "haze.ico 不是圖示檔");
    let count = u16_at(4) as usize;

    let mut res = Vec::new();
    push_resource(&mut res, 0, 0, &[]); // .res 檔規定的空開頭
    let mut group = Vec::new();
    group.extend_from_slice(&[0, 0, 1, 0]);
    group.extend_from_slice(&(count as u16).to_le_bytes());
    for n in 0..count {
        let e = 6 + n * 16;
        let (len, off) = (u32_at(e + 8) as usize, u32_at(e + 12) as usize);
        let id = (n + 1) as u16;
        push_resource(&mut res, 3, id, &ico[off..off + len]); // RT_ICON
        group.extend_from_slice(&ico[e..e + 12]); // 寬、高、色數、保留、平面、位元數、大小
        group.extend_from_slice(&id.to_le_bytes());
    }
    push_resource(&mut res, 14, 1, &group); // RT_GROUP_ICON，編號 1

    let out = std::path::PathBuf::from(std::env::var("OUT_DIR").unwrap()).join("haze-icon.res");
    std::fs::write(&out, res).unwrap();
    println!("cargo:rustc-link-arg-bins={}", out.display());
}

/// 一筆 .res 資源：標頭（型別、名稱都用數字編號）+ 資料，各自補齊到 4 位元組。
fn push_resource(res: &mut Vec<u8>, kind: u16, name: u16, data: &[u8]) {
    res.extend_from_slice(&(data.len() as u32).to_le_bytes());
    res.extend_from_slice(&32u32.to_le_bytes()); // 標頭長度
    res.extend_from_slice(&[0xFF, 0xFF]);
    res.extend_from_slice(&kind.to_le_bytes());
    res.extend_from_slice(&[0xFF, 0xFF]);
    res.extend_from_slice(&name.to_le_bytes());
    res.extend_from_slice(&0u32.to_le_bytes()); // DataVersion
    let flags: u16 = if kind == 0 { 0 } else { 0x1010 }; // MOVEABLE | DISCARDABLE
    res.extend_from_slice(&flags.to_le_bytes());
    let lang: u16 = if kind == 0 { 0 } else { 0x0409 };
    res.extend_from_slice(&lang.to_le_bytes());
    res.extend_from_slice(&0u32.to_le_bytes()); // Version
    res.extend_from_slice(&0u32.to_le_bytes()); // Characteristics
    res.extend_from_slice(data);
    while res.len() % 4 != 0 {
        res.push(0);
    }
}
