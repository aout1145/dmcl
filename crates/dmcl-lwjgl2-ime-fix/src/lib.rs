//! lwjgl2-ime-fix 的资源：上游统一的 installer jar。
//!
//! 资源不放在仓库里：`build.rs` 按 [`RELEASE_TAG`] 从 GitHub release 取回
//! `lwjgl2-ime-fix-installer-<版本>.jar`，整体嵌入二进制。清单、版本模板与生成逻辑
//! 都在 installer jar 里，这里不拆包、不重复实现；由调用方解析清单并运行安装器。

/// 补丁资源的版本；release tag 是 `v` + 它。
///
/// 这个 crate 的版本号就是补丁的版本号，发版时保证与 release tag 一致。
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// 补丁 release 的 tag。
pub const RELEASE_TAG: &str = concat!("v", env!("CARGO_PKG_VERSION"));

/// 上游 installer jar 的完整字节。
pub fn installer_jar() -> &'static [u8] {
    include_bytes!(concat!(
        env!("OUT_DIR"),
        "/lwjgl2-ime-fix-installer-",
        env!("CARGO_PKG_VERSION"),
        ".jar"
    ))
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use super::*;

    #[test]
    fn the_embedded_archive_is_the_unified_installer_jar() {
        let mut archive = zip::ZipArchive::new(Cursor::new(installer_jar())).unwrap();
        for name in [
            "install_profile.json",
            "versions/2.9.0/version.json",
            "versions/2.9.1/version.json",
            "versions/2.9.1-nightly-20131120/version.json",
            "versions/2.9.3/version.json",
            "versions/2.9.4-nightly-20150209/version.json",
            "data/lwjgl-ime-fix-2.9.0.jar",
            "data/lwjgl-ime-fix-2.9.1.jar",
            "data/lwjgl-ime-fix-2.9.1-nightly-20131120.jar",
            "data/lwjgl-ime-fix-2.9.3.jar",
            "data/lwjgl-ime-fix-2.9.4-nightly-20150209.jar",
            "data/liblwjgl2_ime_fix.so",
            "data/liblwjgl2_ime_fix64.so",
            "data/lwjgl2_ime_fix.dll",
            "data/lwjgl2_ime_fix64.dll",
            "lwjgl2imefix/installer/Installer.class",
        ] {
            assert!(archive.by_name(name).is_ok(), "安装器缺少 {name}");
        }
    }
}
