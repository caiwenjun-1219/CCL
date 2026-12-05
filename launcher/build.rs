//! 给 Windows 产物嵌图标和版本信息。其它平台直接跳过。

fn main() {
    println!("cargo:rerun-if-changed=assets/icon.ico");
    println!("cargo:rerun-if-changed=build.rs");

    #[cfg(windows)]
    {
        let mut res = winres::WindowsResource::new();
        res.set_icon("assets/icon.ico");
        res.set("FileDescription", "CCL Launcher");
        res.set("ProductName", "CCL Launcher");
        res.set("OriginalFilename", "ccl-launcher.exe");
        res.set("LegalCopyright", "CCL");
        // 版本号以 Cargo.toml 为准，避免两处维护。
        res.set("ProductVersion", env!("CARGO_PKG_VERSION"));
        res.set("FileVersion", env!("CARGO_PKG_VERSION"));
        if let Err(e) = res.compile() {
            // 没有 rc.exe 时不该让整个构建失败，只是产物没有图标。
            println!("cargo:warning=嵌入 Windows 资源失败（可能缺少 rc.exe）：{e}");
        }
    }
}
