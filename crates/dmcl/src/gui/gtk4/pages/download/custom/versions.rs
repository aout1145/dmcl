//! Minecraft 版本清单适配：把数据源转成 `VersionItem` 与取数器。

use dmcl_mcmeta::source::McMetaSource;
use dmcl_mirror::Source;

use crate::gui::gtk4::pages::download::common::version_select::{
    Badge, FetchVersions, VersionItem, fetcher,
};

/// Minecraft 版本清单的取数器：**忽略上下文**，一次取全清单。
pub(super) fn mc_fetcher(source: Source) -> FetchVersions {
    fetcher(move |_context: &str| {
        let source = source.clone();
        async move {
            let manifest = source.fetch_version_manifest().await?;
            Ok(mc_items(manifest))
        }
    })
}

/// 原版清单 → 条目：`latest.release` / `latest.snapshot` 置顶，类型合并「远古」。
pub(super) fn mc_items(
    manifest: dmcl_mcmeta::vanilla::manifest::VersionManifest,
) -> Vec<VersionItem> {
    let latest_release = manifest
        .latest
        .as_ref()
        .map(|latest| latest.release.clone())
        .unwrap_or_default();
    let latest_snapshot = manifest
        .latest
        .as_ref()
        .map(|latest| latest.snapshot.clone())
        .unwrap_or_default();

    manifest
        .versions
        .iter()
        .map(|entry| {
            // old_alpha / old_beta（以及部分镜像的 alpha / beta）统一并成「远古」，
            // 免得筛选 chips 跟着远程数据的措辞变化。
            let kind = match entry.kind.as_str() {
                "old_alpha" | "old_beta" | "alpha" | "beta" => "old",
                other => other,
            };
            let mut badges = Vec::new();
            if entry.id == latest_release {
                badges.push(Badge::new("latest", "最新正式版"));
            } else if entry.id == latest_snapshot {
                badges.push(Badge::new("latest", "最新预览版"));
            }
            VersionItem {
                id: entry.id.clone(),
                label: entry.id.clone(),
                kind: kind.to_string(),
                badges,
                release_time: entry
                    .release_time
                    .as_deref()
                    .map(|time| time.chars().take(10).collect()),
                note: None,
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use dmcl_mcmeta::vanilla::manifest::{LatestVersions, VersionManifest, VersionManifestEntry};

    fn labels(item: &VersionItem) -> Vec<&str> {
        item.badges
            .iter()
            .map(|badge| badge.label.as_str())
            .collect()
    }

    fn manifest_entry(id: &str, kind: &str) -> VersionManifestEntry {
        VersionManifestEntry {
            id: id.to_string(),
            kind: kind.to_string(),
            ..Default::default()
        }
    }

    #[test]
    fn mc_items_merge_old_kinds_and_badge_latest() {
        let mut release = manifest_entry("1.21.10", "release");
        release.release_time = Some("2026-09-15T11:23:02+00:00".to_string());
        let manifest = VersionManifest {
            versions: vec![
                manifest_entry("24w00a", "snapshot"),
                release,
                manifest_entry("a1.0", "old_alpha"),
            ],
            latest: Some(LatestVersions {
                release: "1.21.10".to_string(),
                snapshot: "24w00a".to_string(),
            }),
        };

        let items = mc_items(manifest);
        assert_eq!(labels(&items[0]), vec!["最新预览版"]);
        assert_eq!(labels(&items[1]), vec!["最新正式版"]);
        // 右侧小字只显示日期部分。
        assert_eq!(items[1].release_time.as_deref(), Some("2026-09-15"));
        // old_alpha / old_beta 合并成 old，供「远古」chip 过滤。
        assert_eq!(items[2].kind, "old");
        assert!(items[2].badges.is_empty());
    }
}
