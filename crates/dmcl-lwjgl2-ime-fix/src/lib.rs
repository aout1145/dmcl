//! lwjgl2-ime-fix 的补丁资源：类型化的 manifest 与嵌入的类补丁 jar。
//!
//! 资源不放在仓库里：`build.rs` 按 [`RELEASE_TAG`] 从 GitHub release 取回
//! `manifest.json`，再按它列出的类补丁取回对应 jar，校验 `sha1` / `size` 后写进
//! `OUT_DIR`。运行时解析的是同一份 manifest。
//!
//! 这里只有资源，没有 Minecraft：按 LWJGL 版本挑补丁、怎么把类写回官方 jar 都由调用方
//! 决定。

use std::sync::LazyLock;

pub mod manifest;

pub use manifest::Entry;

/// 补丁资源的版本；release tag 是 `v` + 它。
///
/// 这个 crate 的版本号就是补丁的版本号，发版时保证与 release tag 一致。
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// 补丁 release 的 tag。
pub const RELEASE_TAG: &str = concat!("v", env!("CARGO_PKG_VERSION"));

/// 构建时取回的 `manifest.json`。
static MANIFEST: LazyLock<Vec<Entry>> = LazyLock::new(|| {
    manifest::parse(include_str!(concat!(env!("OUT_DIR"), "/manifest.json")))
        .expect("manifest.json 无法解析")
});

/// 上游 manifest 的全部产物，包括本 crate 不嵌入的 Linux natives jar。
pub fn manifest() -> &'static [Entry] {
    &MANIFEST
}

/// 一个嵌入的类补丁。
#[derive(Debug)]
pub struct Patch {
    /// manifest 里对应的条目。
    pub entry: &'static Entry,
    /// 补丁 jar 的字节。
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

static PATCHES: LazyLock<Vec<Patch>> = LazyLock::new(|| {
    JARS.iter()
        .map(|(artifact, bytes)| {
            let entry = MANIFEST
                .iter()
                .find(|entry| entry.artifact == *artifact)
                .unwrap_or_else(|| panic!("manifest.json 里没有 {artifact}"));
            Patch { entry, bytes }
        })
        .collect()
});

/// 全部嵌入的类补丁。
pub fn patches() -> &'static [Patch] {
    &PATCHES
}

/// 按 LWJGL 版本线找嵌入的类补丁。
pub fn patch(lwjgl: &str) -> Option<&'static Patch> {
    patches().iter().find(|patch| patch.entry.target == lwjgl)
}

#[cfg(test)]
mod tests {
    use super::*;
    use sha1::Digest;

    #[test]
    fn the_manifest_lists_both_lines_and_their_natives() {
        let class_patches: Vec<_> = manifest()
            .iter()
            .filter(|entry| entry.is_class_patch())
            .collect();
        assert_eq!(class_patches.len(), 2);

        let natives: Vec<_> = manifest()
            .iter()
            .filter(|entry| !entry.is_class_patch())
            .collect();
        assert!(!natives.is_empty());
        for entry in natives {
            assert_eq!(entry.platform.as_deref(), Some("linux"));
        }
    }

    #[test]
    fn every_class_patch_is_embedded_and_matches_the_manifest() {
        let class_patches = manifest()
            .iter()
            .filter(|entry| entry.is_class_patch())
            .count();
        assert_eq!(patches().len(), class_patches);

        for patch in patches() {
            assert_eq!(patch.bytes.len() as u64, patch.entry.size);
            assert_eq!(
                hex::encode(sha1::Sha1::digest(patch.bytes)),
                patch.entry.sha1
            );
            assert!(
                patch
                    .entry
                    .classes
                    .iter()
                    .any(|class| class == "WindowsKeyboard.class"),
                "{} 的 manifest 条目缺少 WindowsKeyboard",
                patch.entry.target
            );
        }
    }

    #[test]
    fn lookup_is_by_lwjgl_line() {
        assert_eq!(
            patch("2.9.1").map(|patch| patch.entry.target.as_str()),
            Some("2.9.1")
        );
        assert!(patch("2.9.4-nightly-20150209").is_some());
        assert!(patch("2.9.2-nightly-20140822").is_none());
    }
}
