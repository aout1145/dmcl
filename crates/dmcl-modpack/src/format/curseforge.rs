//! CurseForge 整合包清单（`manifest.json`）。

use std::path::Path;

use anyhow::{Context, Result, bail};
use serde::Deserialize;

use crate::model::{LoaderRef, ManifestFile, ModpackFormat, ModpackManifest};

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CurseForgeManifest {
    #[serde(default)]
    manifest_type: Option<String>,
    #[serde(default)]
    manifest_version: Option<u32>,
    name: String,
    #[serde(default)]
    version: Option<String>,
    #[serde(default)]
    author: Option<String>,
    minecraft: CurseForgeMinecraft,
    #[serde(default)]
    files: Vec<CurseForgeFile>,
    #[serde(default)]
    overrides: Option<String>,
}

#[derive(Debug, Deserialize)]
struct CurseForgeMinecraft {
    version: String,
    #[serde(default, rename = "modLoaders")]
    mod_loaders: Vec<CurseForgeLoader>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CurseForgeLoader {
    id: String,
    #[serde(default)]
    primary: bool,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CurseForgeFile {
    #[serde(rename = "projectID")]
    project_id: u64,
    #[serde(rename = "fileID")]
    file_id: u64,
}

fn selected_mod_loader(manifest: &CurseForgeManifest) -> Result<Option<&CurseForgeLoader>> {
    let loaders = &manifest.minecraft.mod_loaders;
    let primary: Vec<_> = loaders.iter().filter(|loader| loader.primary).collect();
    if loaders.is_empty() {
        return Ok(None);
    }
    if primary.len() == 1 {
        return Ok(Some(primary[0]));
    }
    if loaders.len() == 1 {
        return Ok(loaders.first());
    }
    bail!("整合包同时声明了多个加载器且没有唯一主加载器，无法自动安装")
}

pub(crate) fn parse(archive: &Path, text: &str) -> Result<ModpackManifest> {
    let manifest: CurseForgeManifest =
        serde_json::from_str(text).context("无法解析 CurseForge 清单 manifest.json")?;
    if manifest.manifest_type.as_deref() != Some("minecraftModpack") {
        bail!("manifest.json 不是 CurseForge 整合包清单");
    }
    if manifest.manifest_version != Some(1) {
        bail!(
            "不支持的 CurseForge 清单版本 {:?}",
            manifest.manifest_version
        );
    }
    let minecraft_version = manifest.minecraft.version.trim().to_string();
    if minecraft_version.is_empty() {
        bail!("整合包没有声明 Minecraft 版本");
    }

    let loaders = match selected_mod_loader(&manifest)? {
        Some(selected) => {
            let (name, version) = selected
                .id
                .split_once('-')
                .with_context(|| format!("CurseForge 加载器标识不合法：{}", selected.id))?;
            vec![LoaderRef {
                name: name.to_string(),
                version: version.to_string(),
            }]
        }
        None => Vec::new(),
    };

    let overrides = manifest
        .overrides
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .unwrap_or("overrides")
        .trim_end_matches('/')
        .to_string();

    let files = manifest
        .files
        .into_iter()
        .map(|file| ManifestFile::CurseForge {
            project_id: file.project_id,
            file_id: file.file_id,
        })
        .collect();

    Ok(ModpackManifest {
        format: ModpackFormat::CurseForge,
        archive: archive.to_path_buf(),
        name: manifest.name,
        version: manifest.version,
        author: manifest.author,
        minecraft_version,
        loaders,
        files,
        overrides_roots: if overrides.is_empty() {
            Vec::new()
        } else {
            vec![overrides]
        },
        skipped_files: 0,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn curseforge_manifest_requires_a_unique_loader() {
        let parse = |loaders: &str| -> CurseForgeManifest {
            serde_json::from_str(&format!(
                r#"{{"manifestType":"minecraftModpack","manifestVersion":1,"name":"P",
                    "minecraft":{{"version":"1.20.1","modLoaders":{loaders}}}}}"#
            ))
            .unwrap()
        };
        let one = parse(r#"[{"id":"forge-47.2.0"}]"#);
        assert_eq!(
            selected_mod_loader(&one).unwrap().unwrap().id,
            "forge-47.2.0"
        );
        let primary = parse(
            r#"[{"id":"forge-47.2.0","primary":false},{"id":"neoforge-47.1.106","primary":true}]"#,
        );
        assert_eq!(
            selected_mod_loader(&primary).unwrap().unwrap().id,
            "neoforge-47.1.106"
        );
        let ambiguous = parse(r#"[{"id":"forge-47.2.0"},{"id":"neoforge-47.1.106"}]"#);
        assert!(selected_mod_loader(&ambiguous).is_err());
        let none = parse("[]");
        assert!(selected_mod_loader(&none).unwrap().is_none());
    }

    #[test]
    fn curseforge_parse_maps_manifest_into_the_unified_model() {
        let text = r#"{
            "manifestType": "minecraftModpack",
            "manifestVersion": 1,
            "name": "CF Pack",
            "version": "2.0",
            "author": "me",
            "minecraft": {
                "version": "1.20.1",
                "modLoaders": [{"id": "forge-47.2.0", "primary": true}]
            },
            "files": [{"projectID": 123, "fileID": 456, "required": false}],
            "overrides": "custom-overrides/"
        }"#;
        let manifest = parse(Path::new("/tmp/pack.zip"), text).unwrap();
        assert_eq!(manifest.format, ModpackFormat::CurseForge);
        assert_eq!(manifest.name, "CF Pack");
        assert_eq!(manifest.version.as_deref(), Some("2.0"));
        assert_eq!(manifest.author.as_deref(), Some("me"));
        assert_eq!(manifest.minecraft_version, "1.20.1");
        assert_eq!(manifest.loaders.len(), 1);
        assert_eq!(manifest.loaders[0].name, "forge");
        assert_eq!(manifest.loaders[0].version, "47.2.0");
        assert_eq!(
            manifest.overrides_roots,
            vec!["custom-overrides".to_string()]
        );
        assert_eq!(manifest.files.len(), 1);
        assert!(matches!(
            manifest.files[0],
            ManifestFile::CurseForge {
                project_id: 123,
                file_id: 456
            }
        ));
    }
}
