//! lwjgl2-ime-fix 的补丁资源：类型化的 manifest、嵌入的类补丁 jar 与 Windows 辅助 DLL。
//!
//! 资源不放在仓库里：`build.rs` 按 [`RELEASE_TAG`] 从 GitHub release 取回
//! `manifest.json`，再按 `downloads` 列出的组件取回类补丁 jar 与辅助 DLL，校验
//! `sha1` / `size` 后写进 `OUT_DIR`。运行时解析的是同一份 manifest。
//!
//! 这里只有资源，没有 Minecraft：按 LWJGL 版本挑补丁、怎么把类与 DLL 写进官方 jar 都由
//! 调用方决定。

use std::sync::LazyLock;

pub mod manifest;

pub use manifest::{ClassPatch, Manifest, WindowsHelper};

/// 补丁资源的版本；release tag 是 `v` + 它。
///
/// 这个 crate 的版本号就是补丁的版本号，发版时保证与 release tag 一致。
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// 补丁 release 的 tag。
pub const RELEASE_TAG: &str = concat!("v", env!("CARGO_PKG_VERSION"));

/// 构建时取回的 `manifest.json`。
static MANIFEST: LazyLock<Manifest> = LazyLock::new(|| {
    manifest::parse(include_str!(concat!(env!("OUT_DIR"), "/manifest.json")))
        .expect("manifest.json 无法解析")
});

/// 上游 manifest，包括本 crate 不嵌入的完整替换文件参考信息。
pub fn manifest() -> &'static Manifest {
    &MANIFEST
}

/// 一个嵌入的类补丁。
#[derive(Debug)]
pub struct Patch {
    /// 对应的 LWJGL 版本线。
    pub target: &'static str,
    /// manifest 里对应的条目。
    pub entry: &'static ClassPatch,
    /// 补丁 jar 的字节。
    pub bytes: &'static [u8],
}

/// 一个嵌入的 Windows 辅助 DLL。
#[derive(Debug)]
pub struct Helper {
    /// manifest 里的架构键（`x86` / `x64`）。
    pub arch: &'static str,
    /// manifest 里对应的条目。
    pub entry: &'static WindowsHelper,
    /// DLL 的字节。
    pub bytes: &'static [u8],
}

/// 嵌入的类补丁；每一项都必须在 manifest 里有对应条目。
const JARS: &[(&str, &[u8])] = &[
    (
        "lwjgl-ime-fix-2.9.1.jar",
        include_bytes!(concat!(env!("OUT_DIR"), "/lwjgl-ime-fix-2.9.1.jar")),
    ),
    (
        "lwjgl-ime-fix-2.9.4-nightly-20150209.jar",
        include_bytes!(concat!(
            env!("OUT_DIR"),
            "/lwjgl-ime-fix-2.9.4-nightly-20150209.jar"
        )),
    ),
];

/// 嵌入的 Windows 辅助 DLL。
const HELPER_FILES: &[(&str, &[u8])] = &[
    (
        "lwjgl2_ime_fix.dll",
        include_bytes!(concat!(env!("OUT_DIR"), "/lwjgl2_ime_fix.dll")),
    ),
    (
        "lwjgl2_ime_fix64.dll",
        include_bytes!(concat!(env!("OUT_DIR"), "/lwjgl2_ime_fix64.dll")),
    ),
];

static PATCHES: LazyLock<Vec<Patch>> = LazyLock::new(|| {
    JARS.iter()
        .map(|(artifact, bytes)| {
            let (target, entry) = MANIFEST
                .downloads
                .class_patches
                .iter()
                .find(|(_, entry)| entry.artifact == *artifact)
                .unwrap_or_else(|| panic!("manifest.json 里没有 {artifact}"));
            Patch {
                target: target.as_str(),
                entry,
                bytes,
            }
        })
        .collect()
});

static HELPERS: LazyLock<Vec<Helper>> = LazyLock::new(|| {
    HELPER_FILES
        .iter()
        .map(|(artifact, bytes)| {
            let (arch, entry) = MANIFEST
                .downloads
                .windows_helpers
                .iter()
                .find(|(_, entry)| entry.artifact == *artifact)
                .unwrap_or_else(|| panic!("manifest.json 里没有 {artifact}"));
            Helper {
                arch: arch.as_str(),
                entry,
                bytes,
            }
        })
        .collect()
});

/// 全部嵌入的类补丁。
pub fn patches() -> &'static [Patch] {
    &PATCHES
}

/// 按 LWJGL 版本线找嵌入的类补丁。
pub fn patch(lwjgl: &str) -> Option<&'static Patch> {
    patches().iter().find(|patch| patch.target == lwjgl)
}

/// 全部嵌入的 Windows 辅助 DLL。
pub fn helpers() -> &'static [Helper] {
    &HELPERS
}

#[cfg(test)]
mod tests {
    use super::*;
    use sha1::Digest;

    #[test]
    fn the_manifest_lists_both_lines_and_both_helpers() {
        assert_eq!(manifest().schema, 1);
        assert_eq!(manifest().downloads.class_patches.len(), 2);
        let helpers = &manifest().downloads.windows_helpers;
        assert_eq!(helpers.len(), 2);
        assert_eq!(helpers["x86"].artifact, "lwjgl2_ime_fix.dll");
        assert_eq!(helpers["x64"].artifact, "lwjgl2_ime_fix64.dll");
        for line in ["2.9.1", "2.9.4-nightly-20150209"] {
            let generated = &manifest().generated[line];
            assert!(!generated.lwjgl.sha1.is_empty());
            assert!(!generated.natives_linux.sha1.is_empty());
            assert!(!generated.natives_windows.sha1.is_empty());
        }
    }

    #[test]
    fn every_class_patch_is_embedded_and_matches_the_manifest() {
        assert_eq!(patches().len(), manifest().downloads.class_patches.len());

        for patch in patches() {
            assert_eq!(patch.bytes.len() as u64, patch.entry.size);
            assert_eq!(
                hex::encode(sha1::Sha1::digest(patch.bytes)),
                patch.entry.sha1
            );
            for class in [
                "LinuxKeyboard.class",
                "WindowsKeyboard.class",
                "WindowsDisplay.class",
            ] {
                assert!(
                    patch.entry.classes.iter().any(|name| name.ends_with(class)),
                    "{} 的 manifest 条目缺少 {class}",
                    patch.target
                );
            }
        }
    }

    #[test]
    fn every_windows_helper_is_embedded_and_matches_the_manifest() {
        assert_eq!(helpers().len(), manifest().downloads.windows_helpers.len());

        for helper in helpers() {
            assert_eq!(helper.bytes.len() as u64, helper.entry.size);
            assert_eq!(
                hex::encode(sha1::Sha1::digest(helper.bytes)),
                helper.entry.sha1
            );
            let expected = if helper.arch == "x64" {
                "lwjgl2_ime_fix64.dll"
            } else {
                "lwjgl2_ime_fix.dll"
            };
            assert_eq!(helper.entry.artifact, expected);
        }
    }

    #[test]
    fn lookup_is_by_lwjgl_line() {
        assert_eq!(patch("2.9.1").map(|patch| patch.target), Some("2.9.1"));
        assert!(patch("2.9.4-nightly-20150209").is_some());
        assert!(patch("2.9.2-nightly-20140822").is_none());
    }
}
