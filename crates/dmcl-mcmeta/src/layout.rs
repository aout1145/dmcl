//! 本地 `.minecraft` 目录布局。

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use path_clean::PathClean;

use crate::os::{Arch, Os};

/// 把路径变成绝对路径并归一化（处理 `.` / `..` / 重复分隔符）。
pub fn absolute(path: impl AsRef<Path>) -> PathBuf {
    let path = path.as_ref();
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .unwrap_or_else(|_| PathBuf::from("."))
            .join(path)
    };
    absolute.clean()
}

/// `versions/<version_name>` —— 一个版本自己的目录。
pub fn version_dir(root_path: &Path, version_name: &str) -> PathBuf {
    root_path.join("versions").join(version_name)
}

/// `versions/<version_name>/<version_name>.json`。
pub fn version_json_path(root_path: &Path, version_name: &str) -> PathBuf {
    version_dir(root_path, version_name).join(format!("{version_name}.json"))
}

/// `versions/<version_name>/<version_name>.jar`。
pub fn version_jar_path(root_path: &Path, version_name: &str) -> PathBuf {
    version_dir(root_path, version_name).join(format!("{version_name}.jar"))
}

/// 一个已安装的版本（`versions/<name>/` 目录）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstalledVersion {
    /// 本地版本名（目录名，也是启动时用的 `version-name`）。
    pub name: String,
    /// 版本目录 `versions/<name>`。
    pub dir: PathBuf,
    /// 版本 JSON 路径 `versions/<name>/<name>.json`（一定存在）。
    pub json_path: PathBuf,
}

/// 列出 `<root_path>/versions/` 下的已安装版本，按名字排序。
///
/// 只有包含 `<name>/<name>.json` 的目录才算已安装版本，其余目录（安装未完成、
/// 残留或其它工具留下的）直接跳过。`versions/` 不存在（还没装过任何版本）时
/// 返回空列表。
pub async fn installed_versions(root_path: &Path) -> Result<Vec<InstalledVersion>> {
    let versions_dir = root_path.join("versions");
    let mut entries = match tokio::fs::read_dir(&versions_dir).await {
        Ok(entries) => entries,
        // 还没装过任何版本
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(err) => {
            return Err(err).with_context(|| format!("无法读取 {}", versions_dir.display()));
        }
    };

    let mut versions = Vec::new();
    while let Some(entry) = entries
        .next_entry()
        .await
        .with_context(|| format!("无法读取 {}", versions_dir.display()))?
    {
        let file_type = entry
            .file_type()
            .await
            .with_context(|| format!("无法读取 {}", entry.path().display()))?;
        if !file_type.is_dir() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        let dir = entry.path();
        let json_path = dir.join(format!("{name}.json"));
        if !tokio::fs::metadata(&json_path)
            .await
            .is_ok_and(|metadata| metadata.is_file())
        {
            continue;
        }
        versions.push(InstalledVersion {
            name,
            dir,
            json_path,
        });
    }
    versions.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(versions)
}

pub fn libraries_dir(root_path: &Path) -> PathBuf {
    root_path.join("libraries")
}

pub fn assets_dir(root_path: &Path) -> PathBuf {
    root_path.join("assets")
}

/// `assets/indexes/<id>.json`。
pub fn assets_index_path(root_path: &Path, asset_index_id: &str) -> PathBuf {
    assets_dir(root_path)
        .join("indexes")
        .join(format!("{asset_index_id}.json"))
}

/// `assets/objects`。
pub fn assets_objects_dir(root_path: &Path) -> PathBuf {
    assets_dir(root_path).join("objects")
}

/// `assets/virtual/<id>` —— `virtual` 索引（`legacy`）铺开的资源目录。
pub fn assets_virtual_dir(root_path: &Path, asset_index_id: &str) -> PathBuf {
    assets_dir(root_path).join("virtual").join(asset_index_id)
}

/// `resources` —— `map_to_resources` 索引（`pre-1.6`）铺开的资源目录。
pub fn resources_dir(root_path: &Path) -> PathBuf {
    root_path.join("resources")
}

/// natives 解压目录（放在临时目录里）。
///
/// 目录名带上 os 与 java 架构（如 `dmcl-natives-linux-x86_64-<hash>`）：换平台或换 JVM
/// 架构时会落到不同目录，不会把上一次的 natives 混进来。版本名仍然经过 FNV-1a 散列，
/// 避免其中的路径分隔符等字符混进文件名。
pub fn natives_dir(version_name: &str, os: Os, arch: Arch) -> PathBuf {
    std::env::temp_dir().join(format!(
        "dmcl-natives-{}-{}-{:016x}",
        os.mc_name(),
        arch.name(),
        fnv1a64(version_name)
    ))
}

fn fnv1a64(text: &str) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in text.as_bytes() {
        hash ^= *byte as u64;
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_are_absolute_and_normalised() {
        let path = absolute("a/./b/../c");
        assert!(path.is_absolute());
        assert!(path.ends_with("a/c"), "{path:?}");
    }

    #[test]
    fn the_layout_matches_the_official_launcher() {
        let root = Path::new("/mc");
        assert_eq!(
            version_dir(root, "1.20.1"),
            Path::new("/mc/versions/1.20.1")
        );
        assert_eq!(
            version_json_path(root, "1.20.1"),
            Path::new("/mc/versions/1.20.1/1.20.1.json")
        );
        assert_eq!(
            version_jar_path(root, "1.20.1"),
            Path::new("/mc/versions/1.20.1/1.20.1.jar")
        );
        assert_eq!(libraries_dir(root), Path::new("/mc/libraries"));
        assert_eq!(
            assets_index_path(root, "5"),
            Path::new("/mc/assets/indexes/5.json")
        );
        assert_eq!(assets_objects_dir(root), Path::new("/mc/assets/objects"));
        assert_eq!(
            assets_virtual_dir(root, "legacy"),
            Path::new("/mc/assets/virtual/legacy")
        );
        assert_eq!(resources_dir(root), Path::new("/mc/resources"));
    }

    #[test]
    fn natives_directories_are_stable_and_distinct() {
        let (os, arch) = (Os::current(), Arch::X86_64);
        assert_eq!(
            natives_dir("1.20.1", os, arch),
            natives_dir("1.20.1", os, arch)
        );
        assert_ne!(
            natives_dir("1.20.1", os, arch),
            natives_dir("1.20.2", os, arch)
        );
        // 架构不同 ⇒ 目录不同（换 JVM 不会复用上一次的 natives）
        assert_ne!(
            natives_dir("1.20.1", os, Arch::X86_64),
            natives_dir("1.20.1", os, Arch::X86)
        );
        let name = natives_dir("1.20.1", os, Arch::X86_64)
            .file_name()
            .unwrap()
            .to_string_lossy()
            .into_owned();
        assert!(name.starts_with("dmcl-natives-"), "{name}");
        assert!(name.contains("x86_64"), "{name}");
    }

    #[tokio::test]
    async fn installed_versions_require_their_json() {
        let root = std::env::temp_dir().join(format!("dmcl-installed-{}", std::process::id()));
        let _ = tokio::fs::remove_dir_all(&root).await;
        let versions = root.join("versions");
        for name in ["1.20.1", "1.20.1-forge"] {
            tokio::fs::create_dir_all(versions.join(name))
                .await
                .unwrap();
            tokio::fs::write(versions.join(name).join(format!("{name}.json")), "{}")
                .await
                .unwrap();
        }
        // 没有 <name>.json 的目录不算版本：安装未完成、残留或别的 json。
        tokio::fs::create_dir_all(versions.join("1.20.2"))
            .await
            .unwrap();
        tokio::fs::create_dir_all(versions.join("1.20.3"))
            .await
            .unwrap();
        tokio::fs::write(versions.join("1.20.3/other.json"), "{}")
            .await
            .unwrap();
        // 同名文件不算版本
        tokio::fs::write(versions.join("note.txt"), "x")
            .await
            .unwrap();

        let found = installed_versions(&root).await.unwrap();
        let names: Vec<&str> = found.iter().map(|version| version.name.as_str()).collect();
        assert_eq!(names, vec!["1.20.1", "1.20.1-forge"]);
        assert_eq!(found[0].dir, version_dir(&root, "1.20.1"));
        assert_eq!(found[0].json_path, version_json_path(&root, "1.20.1"));

        // 目录不存在 ⇒ 空列表，而不是报错
        let empty = installed_versions(&root.join("nope")).await.unwrap();
        assert!(empty.is_empty());

        tokio::fs::remove_dir_all(&root).await.unwrap();
    }
}
