//! 联网冒烟测试（默认 `#[ignore]`）：
//!
//! ```text
//! cargo test -p dmcl-mcmeta --test online -- --ignored --nocapture
//! ```

use dmcl_mcmeta::source::{McMetaSource, download_source, official_source};
use dmcl_mcmeta::vanilla::{VersionJson, current_jre_platform};
use dmcl_mirror::MirrorPolicy;

#[tokio::test]
#[ignore = "requires network access"]
async fn version_manifest_is_fetched_and_officialised() {
    let source = official_source();
    let manifest = source.fetch_version_manifest().await.expect("manifest");

    assert!(manifest.versions.len() > 10);
    assert!(manifest.latest_release().is_some());
    // 清单里的版本 JSON 地址都是具体地址
    for entry in &manifest.versions {
        assert!(
            entry.url.starts_with("https://piston-meta.mojang.com"),
            "不是官方地址: {}",
            entry.url
        );
        // 地址能展开成可用的候选
        assert!(
            source
                .candidates(&entry.url)
                .iter()
                .all(|url| url.starts_with("https://"))
        );
    }
}

#[tokio::test]
#[ignore = "requires network access"]
async fn a_version_json_can_be_expanded_against_mirrors() {
    let source = official_source();
    let version: VersionJson = source
        .fetch_version_json_by_id("1.7.10")
        .await
        .expect("version json");

    assert_eq!(version.id.as_deref(), Some("1.7.10"));
    assert!(!version.libraries.is_empty());

    // 下载地址是具体地址……
    let value = serde_json::to_value(&version).unwrap();
    let url = value["libraries"][0]["downloads"]["artifact"]["url"]
        .as_str()
        .expect("artifact url");
    assert!(url.starts_with("https://"));

    // ……按镜像展开的候选地址与官方不同（说明镜像确实生效）
    let official = official_source().candidates(url);
    let mirrored = download_source(MirrorPolicy::MirrorFirst).candidates(url);
    assert_ne!(official[0], mirrored[0]);
}

#[tokio::test]
#[ignore = "requires network access"]
async fn fabric_loader_list_can_be_queried() {
    let source = official_source();
    let loaders = source.fetch_fabric_loaders("1.20.1").await.expect("fabric");
    assert!(!loaders.is_empty());
    assert!(loaders.iter().any(|entry| entry.loader.is_stable()));
    // launcherMeta 里的库地址来自 Fabric 自己的仓库。
    let urls: Vec<&str> = loaders
        .iter()
        .flat_map(|entry| {
            let libraries = &entry.launcher_meta.libraries;
            libraries
                .client
                .iter()
                .chain(&libraries.common)
                .chain(&libraries.server)
                .chain(&libraries.development)
        })
        .flat_map(|library| {
            [
                library.url.as_deref(),
                library
                    .downloads
                    .as_ref()
                    .and_then(|downloads| downloads.artifact.as_ref())
                    .and_then(|artifact| artifact.url.as_deref()),
            ]
        })
        .flatten()
        .collect();
    assert!(
        urls.iter()
            .any(|url| url.starts_with("https://maven.fabricmc.net")),
        "{urls:?}"
    );
}

#[tokio::test]
#[ignore = "requires network access"]
async fn fabric_loader_list_is_empty_for_unsupported_game_versions() {
    let source = official_source();
    // 1.0.0 早于 Fabric 支持的版本，loader 接口对它返回 400；
    // 取数应当当成「没有可用版本」而不是失败。
    let loaders = source.fetch_fabric_loaders("1.0.0").await.expect("fabric");
    assert!(loaders.is_empty());
}

#[tokio::test]
#[ignore = "requires network access"]
async fn optifine_list_can_be_queried() {
    // 列表与下载都固定走 bmclapi，与构造下载源时选的策略无关。
    let source = official_source();
    let versions = source
        .fetch_optifine_versions("1.19")
        .await
        .expect("optifine");
    assert!(versions.iter().any(|entry| !entry.is_preview()));
    assert!(versions.iter().any(|entry| entry.is_preview()));
    assert!(versions.iter().all(|entry| {
        entry
            .download_url()
            .starts_with("https://bmclapi2.bangbang93.com/optifine/")
    }));
}

#[tokio::test]
#[ignore = "requires network access"]
async fn jre_manifest_points_at_a_runtime_for_the_current_platform() {
    let source = official_source();
    let manifest = source.fetch_jre_manifest().await.expect("jre manifest");
    assert!(!manifest.platforms.is_empty());

    let platform = current_jre_platform().expect("当前平台应有 Mojang 提供的运行时");
    let entry = manifest
        .runtime("java-runtime-gamma", platform)
        .expect("java-runtime-gamma");
    let url = entry.manifest.as_ref().expect("manifest 地址").url.clone();
    assert!(url.starts_with("https://piston-meta.mojang.com/"));

    let runtime = source
        .fetch_jre_runtime_manifest(&url)
        .await
        .expect("runtime manifest");
    assert!(
        runtime
            .files
            .values()
            .any(|file| file.executable == Some(true))
    );
    for file in runtime.files.values() {
        let Some(downloads) = &file.downloads else {
            continue;
        };
        for artifact in [&downloads.raw, &downloads.lzma].into_iter().flatten() {
            let url = artifact.url.as_deref().unwrap_or_default();
            assert!(
                url.starts_with("https://piston-data.mojang.com/"),
                "不是官方地址: {url}"
            );
        }
    }
}
