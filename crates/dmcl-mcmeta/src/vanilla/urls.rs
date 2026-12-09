//! 原版的地址与取数（版本清单 / 版本 JSON / 资源索引）。

use anyhow::{anyhow, Result};

use dmcl_mirror::Source;

use crate::source::Root;
use crate::vanilla::manifest::VersionManifest;
use crate::vanilla::version::VersionJson;

/// 一个资源对象：`<官方 assets base>/<hash 前两位>/<hash>`。
pub fn asset_object_url(hash: &str) -> String {
    format!("{}/{hash}", Root::McAssets.official_base())
}

/// 一个 maven 库：`<官方 maven base>/<仓库相对路径>`。
pub fn maven_library_url(path: &str) -> String {
    format!(
        "{}/{}",
        Root::McMaven.official_base(),
        path.trim_start_matches('/')
    )
}

pub(crate) async fn fetch_version_manifest(source: &Source) -> Result<VersionManifest> {
    let url = format!(
        "{}/mc/game/version_manifest.json",
        Root::McMeta.official_base()
    );
    let mut manifest: VersionManifest = source.fetch_json(&url).await?;
    source.mirror_set().resolve_official_urls(&mut manifest);
    Ok(manifest)
}

/// 按版本号取该版本的版本 JSON（内部先查版本列表拿到地址）。
pub(crate) async fn fetch_version_json_by_id(
    source: &Source,
    version_id: &str,
) -> Result<VersionJson> {
    let manifest = fetch_version_manifest(source).await?;
    let entry = manifest
        .find(version_id)
        .cloned()
        .ok_or_else(|| anyhow!("在版本列表里找不到 {version_id}"))?;
    let mut json: VersionJson = source.fetch_json(&entry.url).await?;
    source.mirror_set().resolve_official_urls(&mut json);
    Ok(json)
}

#[cfg(test)]
mod tests {
    use super::*;
    use dmcl_mirror::MirrorPolicy;

    #[test]
    fn urls_are_built_from_official_bases() {
        assert_eq!(
            asset_object_url("abcdef"),
            "https://resources.download.minecraft.net/abcdef"
        );
        assert_eq!(
            maven_library_url("net/sf/jopt/a.jar"),
            "https://libraries.minecraft.net/net/sf/jopt/a.jar"
        );
    }

    #[test]
    fn candidate_urls_point_at_the_expected_mirror() {
        assert_eq!(
            crate::source::download_source(MirrorPolicy::MirrorFirst)
                .candidates(maven_library_url("a.jar")),
            vec![
                "https://bmclapi2.bangbang93.com/maven/a.jar".to_string(),
                "https://libraries.minecraft.net/a.jar".to_string(),
            ]
        );
    }
}
