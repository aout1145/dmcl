//! 平台加载器版本到 `dmcl-install` 加载器与安装版本的归一化。

use anyhow::{Result, bail};
use dmcl_install::LoaderKind;

/// 平台声明的加载器名（Modrinth 的依赖键或 CurseForge 的 `modLoaders[].id` 前缀）
/// → 安装器使用的加载器与具体版本。
pub(crate) fn resolve(
    name: &str,
    mc_version: &str,
    raw_version: &str,
) -> Result<(LoaderKind, String)> {
    let raw_version = raw_version.trim();
    if raw_version.is_empty() {
        bail!("加载器 {name} 的版本为空");
    }
    let kind_and_version = match name.to_ascii_lowercase().as_str() {
        "fabric" | "fabric-loader" => (LoaderKind::Fabric, raw_version.to_string()),
        "forge" => (LoaderKind::Forge, forge_version(mc_version, raw_version)),
        "neoforge" => (
            LoaderKind::NeoForge,
            neoforge_version(mc_version, raw_version),
        ),
        "quilt" | "quilt-loader" => bail!("暂不支持安装 Quilt 加载器"),
        other => bail!("不支持的加载器：{other}"),
    };
    Ok(kind_and_version)
}

/// Forge 安装器使用 `<mcversion>-<version>` 形式的完整版本号。
fn forge_version(mc_version: &str, raw_version: &str) -> String {
    let prefix = format!("{mc_version}-");
    if raw_version.starts_with(&prefix) {
        raw_version.to_string()
    } else {
        format!("{prefix}{raw_version}")
    }
}

/// NeoForge 1.20.1 的安装器版本形如 `1.20.1-47.1.x`，后续版本直接用 `21.x.x`。
fn neoforge_version(mc_version: &str, raw_version: &str) -> String {
    if mc_version == "1.20.1" {
        let prefix = "1.20.1-";
        if raw_version.starts_with(prefix) {
            raw_version.to_string()
        } else {
            format!("{prefix}{raw_version}")
        }
    } else {
        raw_version.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fabric_versions_are_used_as_is() {
        assert_eq!(
            resolve("fabric-loader", "1.20.1", "0.15.0").unwrap(),
            (LoaderKind::Fabric, "0.15.0".to_string())
        );
    }

    #[test]
    fn forge_versions_get_the_mc_prefix_once() {
        assert_eq!(
            resolve("forge", "1.20.1", "47.2.0").unwrap(),
            (LoaderKind::Forge, "1.20.1-47.2.0".to_string())
        );
        assert_eq!(
            resolve("forge", "1.20.1", "1.20.1-47.2.0").unwrap(),
            (LoaderKind::Forge, "1.20.1-47.2.0".to_string())
        );
    }

    #[test]
    fn neoforge_legacy_versions_get_the_mc_prefix() {
        assert_eq!(
            resolve("neoforge", "1.20.1", "47.1.106").unwrap(),
            (LoaderKind::NeoForge, "1.20.1-47.1.106".to_string())
        );
        assert_eq!(
            resolve("neoforge", "1.21.1", "21.1.72").unwrap(),
            (LoaderKind::NeoForge, "21.1.72".to_string())
        );
    }

    #[test]
    fn quilt_and_unknown_loaders_are_rejected() {
        assert!(resolve("quilt-loader", "1.20.1", "0.20.0").is_err());
        assert!(resolve("liteloader", "1.12.2", "1.12.2").is_err());
    }
}
