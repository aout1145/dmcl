//! 构建脚本：把图标与版本信息编译进 Windows 可执行文件。
//!
//! 资源编译器和产物都是 Windows 专用的，所以只在宿主是 Windows 时执行；
//! 从别的平台交叉编译时不出图标，但不影响构建。

#[cfg(windows)]
fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }

    let icon = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/icon.ico");
    println!("cargo:rerun-if-changed={}", icon.display());

    let mut res = winresource::WindowsResource::new();
    res.set_icon(&icon.to_string_lossy());
    res.set("FileDescription", "Dacite");
    res.set("ProductName", "Dacite");
    res.set("CompanyName", "a_out_");
    res.set("OriginalFilename", "dacite.exe");
    res.set("LegalCopyright", "Copyright © a_out_. GPL-3.0-or-later.");
    res.compile().expect("编译 Windows 资源失败");
}

#[cfg(not(windows))]
fn main() {}
