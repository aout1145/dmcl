//! Modrinth `.mrpack` 清单（`modrinth.index.json`）。

use std::collections::BTreeMap;
use std::path::Path;

use anyhow::{Context, Result, bail};
use serde::Deserialize;

use crate::model::{LoaderRef, ManifestFile, ModpackFormat, ModpackManifest, non_empty_trimmed};

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ModrinthIndex {
    format_version: u32,
    game: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    version_id: String,
    #[serde(default)]
    files: Vec<ModrinthFile>,
    #[serde(default)]
    dependencies: BTreeMap<String, String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ModrinthFile {
    path: String,
    #[serde(default)]
    hashes: ModrinthHashes,
    #[serde(default)]
    env: ModrinthEnv,
    #[serde(default)]
    downloads: Vec<String>,
    #[serde(default)]
    file_size: u64,
}

#[derive(Debug, Default, Deserialize)]
struct ModrinthHashes {
    sha1: Option<String>,
    sha512: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct ModrinthEnv {
    client: Option<String>,
}

pub(crate) fn parse(archive: &Path, text: &str) -> Result<ModpackManifest> {
    let index: ModrinthIndex =
        serde_json::from_str(text).context("无法解析 modrinth.index.json")?;
    if index.format_version != 1 {
        bail!("不支持的 Modrinth 整合包格式版本 {}", index.format_version);
    }
    if index.game != "minecraft" {
        bail!("不支持的整合包游戏类型：{}", index.game);
    }
    let minecraft_version = index
        .dependencies
        .get("minecraft")
        .map(|value| value.trim())
        .filter(|value| !value.is_empty())
        .context("整合包没有声明 Minecraft 版本")?
        .to_string();

    let loaders = index
        .dependencies
        .iter()
        .filter(|(key, _)| key.as_str() != "minecraft")
        .map(|(name, version)| LoaderRef {
            name: name.clone(),
            version: version.clone(),
        })
        .collect();

    let mut files = Vec::new();
    let mut skipped_files = 0;
    for entry in index.files {
        match entry.env.client.as_deref() {
            Some("unsupported") => {
                skipped_files += 1;
                continue;
            }
            Some("required" | "optional") | None => {}
            Some(other) => bail!(
                "整合包文件 {} 的客户端环境标记不受支持：{other}",
                entry.path
            ),
        }
        files.push(ManifestFile::Direct {
            path: entry.path,
            urls: entry.downloads,
            sha1: non_empty_trimmed(entry.hashes.sha1),
            sha512: non_empty_trimmed(entry.hashes.sha512),
            size: (entry.file_size > 0).then_some(entry.file_size),
        });
    }

    Ok(ModpackManifest {
        format: ModpackFormat::Modrinth,
        archive: archive.to_path_buf(),
        name: index.name,
        version: Some(index.version_id),
        author: None,
        minecraft_version,
        loaders,
        files,
        overrides_roots: vec!["overrides".to_string(), "client-overrides".to_string()],
        skipped_files,
    })
}
