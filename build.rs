//! 构建脚本：把 `assets/app-icon.ico` 嵌入 Windows 可执行文件。
//!
//! GPUI 的 Windows 后端通过 `LoadImageW(module, PCWSTR(1), IMAGE_ICON, ...)`
//! 读取资源 ID 1，所以 `.rc` 中的图标编号必须是 1。

fn main() {
    println!("cargo:rerun-if-changed=assets/app-icon.rc");
    println!("cargo:rerun-if-changed=assets/app-icon.ico");

    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }

    // 资源文件位于 assets/，让 RC 能在同一个目录里找到 ICO。
    embed_resource::compile(
        "assets/app-icon.rc",
        embed_resource::ParamsIncludeDirs(["assets"]),
    )
    // 图标只影响外观；缺少资源编译器时不让整个构建失败。
    .manifest_optional()
    .expect("嵌入 Windows 应用图标失败");
}
