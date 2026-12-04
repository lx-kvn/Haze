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
///
/// 同一個 .res 也放版本資訊（RT_VERSION），檔案總管「內容 → 詳細資料」的描述、版本、產品名稱、著作權
/// 才不是空的（2026-12-04 使用者發現 0.1.1 的 exe 這些都空著）。見 [`version_info`]。
fn embed_app_icon() {
    const ICO: &str = "assets/icon/haze.ico";
    println!("cargo:rerun-if-changed={ICO}");
    // 版本號來自 Cargo.toml：改版本號時要重產資源檔
    println!("cargo:rerun-if-changed=Cargo.toml");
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
    push_resource(&mut res, 16, 1, &version_info()); // RT_VERSION，編號 1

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

/// 版本資訊（VS_VERSIONINFO）。版本號讀 Cargo.toml，其他欄位寫死在這裡。
/// 格式：每一塊都是「總長度、值的長度、型別（1 = 文字、0 = 二進位）、UTF-16 名稱、補齊、值、補齊、子區塊」。
fn version_info() -> Vec<u8> {
    let version = std::env::var("CARGO_PKG_VERSION").unwrap();
    let parts: Vec<u32> = version.split(['.', '-', '+']).take(3).map(|p| p.parse().unwrap_or(0)).collect();
    let (major, minor, patch) = (parts[0], parts.get(1).copied().unwrap_or(0), parts.get(2).copied().unwrap_or(0));
    let ms = (major << 16) | minor;
    let ls = patch << 16;

    // VS_FIXEDFILEINFO：13 個 DWORD
    let mut fixed = Vec::new();
    for v in [
        0xFEEF04BDu32, // 簽名
        0x0001_0000,   // 結構版本
        ms, ls,        // 檔案版本
        ms, ls,        // 產品版本
        0x3F, 0,       // 旗標遮罩、旗標
        0x0004_0004,   // VOS_NT_WINDOWS32
        1,             // VFT_APP
        0, 0, 0,       // 子類型、日期
    ] {
        fixed.extend_from_slice(&v.to_le_bytes());
    }

    let strings = [
        ("CompanyName", "lx-kvn".to_string()),
        ("FileDescription", "Haze".to_string()),
        ("FileVersion", version.clone()),
        ("InternalName", "Haze".to_string()),
        ("LegalCopyright", "Copyright (c) 2026 lx-kvn. MIT License.".to_string()),
        ("OriginalFilename", "Haze.exe".to_string()),
        ("ProductName", "Haze".to_string()),
        ("ProductVersion", version.clone()),
    ];
    let mut table_children = Vec::new();
    for (k, v) in strings {
        let w = utf16z(&v);
        table_children.extend(ver_block(k, &w, (w.len() / 2) as u16, 1, &[]));
    }
    // 0409 = 英文（美國），04B0 = Unicode
    let table = ver_block("040904B0", &[], 0, 1, &table_children);
    let string_file_info = ver_block("StringFileInfo", &[], 0, 1, &table);
    let translation = [0x09u8, 0x04, 0xB0, 0x04];
    let var = ver_block("Translation", &translation, 4, 0, &[]);
    let var_file_info = ver_block("VarFileInfo", &[], 0, 1, &var);

    let mut children = string_file_info;
    children.extend(var_file_info);
    ver_block("VS_VERSION_INFO", &fixed, fixed.len() as u16, 0, &children)
}

/// 版本資訊的一塊。每一塊都從 4 位元組對齊的位置開始，所以補齊只要看這塊自己的長度。
fn ver_block(key: &str, value: &[u8], value_len: u16, kind: u16, children: &[u8]) -> Vec<u8> {
    let mut b = vec![0, 0]; // 總長度，最後填
    b.extend_from_slice(&value_len.to_le_bytes());
    b.extend_from_slice(&kind.to_le_bytes());
    b.extend(utf16z(key));
    pad4(&mut b);
    b.extend_from_slice(value);
    pad4(&mut b);
    b.extend_from_slice(children);
    let len = b.len() as u16;
    b[0..2].copy_from_slice(&len.to_le_bytes());
    pad4(&mut b); // 補齊不算進總長度，但下一塊要從對齊的位置開始
    b
}

fn utf16z(s: &str) -> Vec<u8> {
    s.encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect()
}

fn pad4(b: &mut Vec<u8>) {
    while b.len() % 4 != 0 {
        b.push(0);
    }
}
