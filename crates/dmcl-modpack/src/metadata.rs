//! 整合包实例元数据：`<root>/versions/<name>/.dmcl/modpack.json`。

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use dmcl_install::io::write_json_safe;
use dmcl_mcmeta::layout::version_dir;
use serde::{Deserialize, Serialize};

use crate::model::{Modpack, ModpackFormat, ModpackOrigin};
use crate::paths::forward_path;

/// 当前整合包元数据格式版本。
pub const MODPACK_METADATA_FORMAT: u32 = 1;

/// 整合包实例的元数据文件路径：`<root>/versions/<name>/.dmcl/modpack.json`。
pub fn metadata_path(root: &Path, version_name: &str) -> PathBuf {
    version_dir(root, version_name)
        .join(".dmcl")
        .join("modpack.json")
}

/// 该实例是否存在整合包元数据；存在即视为整合包实例（强制版本隔离）。
pub fn is_modpack_instance(root: &Path, version_name: &str) -> bool {
    metadata_path(root, version_name).exists()
}

/// 写入磁盘的整合包元数据。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModpackMetadata {
    pub format: u32,
    pub source: ModpackFormat,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub author: Option<String>,
    pub minecraft: String,
    pub loaders: Vec<MetadataLoader>,
    pub files: Vec<MetadataFile>,
    /// 覆盖层写入的文件及内容摘要，用于升级时识别用户修改过的文件。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub override_files: Vec<MetadataFile>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<ModpackOrigin>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MetadataLoader {
    pub kind: String,
    pub version: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MetadataFile {
    pub path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub size: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sha1: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sha512: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file_id: Option<String>,
}

pub(crate) fn metadata_of(pack: &Modpack, override_files: Vec<MetadataFile>) -> ModpackMetadata {
    ModpackMetadata {
        format: MODPACK_METADATA_FORMAT,
        source: pack.format,
        name: pack.name.clone(),
        version: pack.version.clone(),
        author: pack.author.clone(),
        minecraft: pack.minecraft_version.clone(),
        loaders: pack
            .loaders
            .iter()
            .map(|loader| MetadataLoader {
                kind: loader.kind.as_str().to_string(),
                version: loader.version.clone(),
            })
            .collect(),
        files: pack
            .files
            .iter()
            .map(|file| MetadataFile {
                path: forward_path(&file.path),
                size: file.size,
                sha1: file.sha1.clone(),
                sha512: file.sha512.clone(),
                project_id: file.project_id.clone(),
                file_id: file.file_id.clone(),
            })
            .collect(),
        override_files,
        origin: pack.origin.clone(),
    }
}

pub(crate) async fn write_metadata(
    root: &Path,
    version_name: &str,
    metadata: &ModpackMetadata,
) -> Result<()> {
    write_json_safe(metadata_path(root, version_name), metadata).await
}

/// 读取整合包元数据；文件不存在时返回 `None`。
pub fn read_metadata(root: &Path, version_name: &str) -> Result<Option<ModpackMetadata>> {
    let path = metadata_path(root, version_name);
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(err).with_context(|| format!("无法读取 {}", path.display())),
    };
    let metadata: ModpackMetadata =
        serde_json::from_str(&text).with_context(|| format!("无法解析 {}", path.display()))?;
    if metadata.format != MODPACK_METADATA_FORMAT {
        bail!(
            "不支持的整合包元数据格式版本 {}（当前为 {MODPACK_METADATA_FORMAT}）：{}",
            metadata.format,
            path.display()
        );
    }
    Ok(Some(metadata))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn metadata_path_and_presence_check_follow_the_version_dir() {
        let root = std::env::temp_dir().join(format!("dmcl-modpack-meta-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        assert!(!is_modpack_instance(&root, "pack"));
        let path = metadata_path(&root, "pack");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, "{}").unwrap();
        assert!(is_modpack_instance(&root, "pack"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn metadata_round_trips_and_rejects_unknown_versions() {
        let root =
            std::env::temp_dir().join(format!("dmcl-modpack-meta-rt-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let metadata = ModpackMetadata {
            format: MODPACK_METADATA_FORMAT,
            source: ModpackFormat::Modrinth,
            name: "Pack".to_string(),
            version: Some("1.0".to_string()),
            author: None,
            minecraft: "1.20.1".to_string(),
            loaders: vec![MetadataLoader {
                kind: "fabric".to_string(),
                version: "0.15.0".to_string(),
            }],
            files: vec![MetadataFile {
                path: "mods/a.jar".to_string(),
                size: Some(1),
                sha1: None,
                sha512: None,
                project_id: None,
                file_id: None,
            }],
            override_files: Vec::new(),
            origin: Some(ModpackOrigin {
                project_id: "project".to_string(),
                version_id: "version".to_string(),
                page_url: Some("https://example.com/modpack".to_string()),
                icon_url: Some("https://example.com/icon.png".to_string()),
            }),
        };
        write_metadata(&root, "pack", &metadata).await.unwrap();
        assert_eq!(
            read_metadata(&root, "pack").unwrap(),
            Some(metadata.clone())
        );

        let path = metadata_path(&root, "pack");
        let mut without_origin = serde_json::to_value(&metadata).unwrap();
        without_origin.as_object_mut().unwrap().remove("origin");
        std::fs::write(&path, without_origin.to_string()).unwrap();
        assert_eq!(read_metadata(&root, "pack").unwrap().unwrap().origin, None);
        let mut value = serde_json::to_value(&metadata).unwrap();
        value["format"] = serde_json::json!(99);
        std::fs::write(&path, value.to_string()).unwrap();
        let err = read_metadata(&root, "pack").unwrap_err();
        assert!(
            format!("{err:#}").contains("不支持的整合包元数据格式版本 99"),
            "{err:#}"
        );
        let _ = std::fs::remove_dir_all(&root);
    }
}
