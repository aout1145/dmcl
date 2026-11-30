//! `list` —— 列出**已安装**的版本。

use std::path::Path;

use anyhow::Result;
use dmcl_game::{detect_version, DetectedVersion, VersionRef};

use crate::cli::commands::print_item;

/// `dacite list`。
pub(crate) async fn run(root_path: &Path) -> Result<()> {
    let versions = dmcl_mcmeta::layout::installed_versions(root_path).await?;
    if versions.is_empty() {
        println!("还没有安装任何版本。");
        return Ok(());
    }
    for version in versions {
        let detected = detect_version(&VersionRef::new(root_path, &version.name)).await;
        match detected
            .ok()
            .and_then(|detected| summary(&detected, &version.name))
        {
            Some(summary) => print_item(false, &version.name, &summary),
            None => print_item(false, &version.name, ""),
        }
    }
    Ok(())
}

/// 把识别结果压成名称后面的一段说明；没有任何信息时返回 `None`。
///
/// Minecraft 版本与版本名相同（常见于原版实例）时不再重复显示。
fn summary(detected: &DetectedVersion, name: &str) -> Option<String> {
    let mut parts = Vec::new();
    if let Some(minecraft) = &detected.minecraft {
        if minecraft != name {
            parts.push(minecraft.clone());
        }
    }
    for loader in &detected.loaders {
        let name = loader.kind.display_name();
        parts.push(match &loader.version {
            Some(version) => format!("{name} {version}"),
            None => name.to_string(),
        });
    }
    (!parts.is_empty()).then(|| parts.join(", "))
}

#[cfg(test)]
mod tests {
    use super::*;
    use dmcl_game::{DetectedLoader, DetectedLoaderKind};

    fn loader(kind: DetectedLoaderKind, version: Option<&str>) -> DetectedLoader {
        DetectedLoader {
            kind,
            version: version.map(str::to_owned),
        }
    }

    #[test]
    fn summary_puts_the_minecraft_version_before_the_loaders() {
        let detected = DetectedVersion {
            minecraft: Some("1.12.2".to_string()),
            kind: None,
            loaders: vec![loader(DetectedLoaderKind::Forge, Some("x.xx"))],
        };

        assert_eq!(
            summary(&detected, "自定义名称").as_deref(),
            Some("1.12.2, Forge x.xx")
        );
    }

    #[test]
    fn summary_skips_a_minecraft_version_that_matches_the_name() {
        let detected = DetectedVersion {
            minecraft: Some("1.12.2".to_string()),
            kind: None,
            loaders: Vec::new(),
        };

        assert_eq!(summary(&detected, "1.12.2"), None);
        assert_eq!(
            summary(&detected, "1.12.2-forge").as_deref(),
            Some("1.12.2")
        );
    }

    #[test]
    fn summary_skips_unknown_parts() {
        let detected = DetectedVersion {
            minecraft: None,
            kind: None,
            loaders: vec![
                loader(DetectedLoaderKind::Fabric, Some("0.15.0")),
                loader(DetectedLoaderKind::NeoForge, None),
            ],
        };

        assert_eq!(
            summary(&detected, "自定义名称").as_deref(),
            Some("Fabric 0.15.0, NeoForge")
        );
        assert_eq!(summary(&DetectedVersion::default(), "任意"), None);
    }
}
