fn main() {
    // 介面語言（src/i18n.rs）：原文是繁體中文，其他語言的翻譯在 translations/<語言>/LC_MESSAGES/haze.po，編譯時打包進去。
    // 不分 context：同一句中文在每個畫面翻成同一句，Rust 端也查同一份 .po。
    let config = slint_build::CompilerConfiguration::new()
        .with_style("fluent".into())
        .with_bundled_translations("translations")
        .with_default_translation_context(slint_build::DefaultTranslationContext::None);
    slint_build::compile_with_config("ui/app.slint", config).expect("Slint 編譯失敗");
}
