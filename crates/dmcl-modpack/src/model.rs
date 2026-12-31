//! 格式无关的整合包模型：各格式清单都先归一成 `ModpackManifest`，再解析成 `Modpack`。

use std::path::PathBuf;

use dmcl_install::{InstallSpec, LoaderKind, default_version_name, validate_version_name};
use serde::{Deserialize, Serialize};

/// 整合包来源格式。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModpackFormat {
    Modrinth,
    CurseForge,
}

impl ModpackFormat {
    pub fn display_name(self) -> &'static str {
        match self {
            Self::Modrinth => "Modrinth",
            Self::CurseForge => "CurseForge",
        }
    }
}

/// 整合包要求的加载器与具体版本（已归一化成安装器使用的版本号）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModpackLoader {
    pub kind: LoaderKind,
    pub version: String,
}

/// 整合包里的一个待下载文件。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModpackFile {
    /// 相对实例目录（版本目录）的目标路径。
    pub path: PathBuf,
    /// 候选下载地址，靠前的先试。
    pub urls: Vec<String>,
    pub sha1: Option<String>,
    pub sha512: Option<String>,
    pub size: Option<u64>,
    /// 附加到下载请求的头部（CurseForge 的 `x-api-key`）。
    pub headers: Vec<(String, String)>,
    /// 平台项目 / 文件 id（只用于元数据记录）。
    pub project_id: Option<String>,
    pub file_id: Option<String>,
}

/// 整合包内的覆盖层归档与要提取的顶层目录（按顺序覆盖）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Overrides {
    pub archive: PathBuf,
    pub roots: Vec<String>,
}

/// 在线来源信息：平台项目、版本与项目页链接；本地导入没有这项信息。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModpackOrigin {
    pub project_id: String,
    pub version_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub page_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon_url: Option<String>,
}

/// 统一的整合包模型：所有格式解析与文件解析完成后都得到这个结构。
#[derive(Debug, Clone)]
pub struct Modpack {
    pub format: ModpackFormat,
    pub name: String,
    pub version: Option<String>,
    pub author: Option<String>,
    pub minecraft_version: String,
    pub loaders: Vec<ModpackLoader>,
    pub files: Vec<ModpackFile>,
    pub overrides: Overrides,
    /// 平台项目图标（图片字节）；无法识别或获取时为 `None`。
    pub icon: Option<Vec<u8>>,
    /// 在线来源信息；由在线浏览导入的调用方填入，本地导入为 `None`。
    pub origin: Option<ModpackOrigin>,
    /// 因 `env.client == "unsupported"` 跳过的文件数。
    pub skipped_files: usize,
}

impl Modpack {
    /// 构造对应的基础 [`InstallSpec`]；调用方可继续追加内置补丁。
    pub fn install_spec(&self, version_name: impl Into<String>) -> InstallSpec {
        let mut spec = InstallSpec::new(self.minecraft_version.clone(), version_name);
        for loader in &self.loaders {
            spec = spec.with_loader(loader.kind, loader.version.clone());
        }
        spec
    }

    /// 默认实例名：优先整合包名称；不合法时回退到 Minecraft 版本加加载器的默认命名。
    pub fn suggested_name(&self) -> String {
        let name = self.name.trim();
        if !name.is_empty() && validate_version_name(name).is_ok() {
            return name.to_string();
        }
        let loaders: Vec<(LoaderKind, Option<&str>)> = self
            .loaders
            .iter()
            .map(|loader| (loader.kind, Some(loader.version.as_str())))
            .collect();
        default_version_name(&self.minecraft_version, &loaders)
    }
}

/// 格式解析器产出的中间清单：不同格式的原始结构先映射到这套模型。
#[derive(Debug, Clone)]
pub(crate) struct ModpackManifest {
    pub format: ModpackFormat,
    pub archive: PathBuf,
    pub name: String,
    pub version: Option<String>,
    pub author: Option<String>,
    pub minecraft_version: String,
    /// 平台加载器名与原始版本号，由公共解析流程归一化。
    pub loaders: Vec<LoaderRef>,
    pub files: Vec<ManifestFile>,
    /// 覆盖层顶层目录的原始名称，由公共解析流程校验。
    pub overrides_roots: Vec<String>,
    pub skipped_files: usize,
}

#[derive(Debug, Clone)]
pub(crate) struct LoaderRef {
    pub name: String,
    pub version: String,
}

/// 清单里的一个文件：直接给下载地址，或引用平台上的项目 / 文件 id。
#[derive(Debug, Clone)]
pub(crate) enum ManifestFile {
    Direct {
        /// 相对实例目录的目标路径。
        path: String,
        urls: Vec<String>,
        sha1: Option<String>,
        sha512: Option<String>,
        size: Option<u64>,
    },
    CurseForge {
        project_id: u64,
        file_id: u64,
    },
}

pub(crate) fn non_empty_trimmed(value: Option<String>) -> Option<String> {
    value
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pack(name: &str) -> Modpack {
        Modpack {
            format: ModpackFormat::Modrinth,
            name: name.to_string(),
            version: None,
            author: None,
            minecraft_version: "1.20.1".to_string(),
            loaders: vec![ModpackLoader {
                kind: LoaderKind::Fabric,
                version: "0.15.0".to_string(),
            }],
            files: Vec::new(),
            overrides: Overrides {
                archive: PathBuf::from("a"),
                roots: Vec::new(),
            },
            icon: None,
            origin: None,
            skipped_files: 0,
        }
    }

    #[test]
    fn suggested_name_falls_back_when_pack_name_is_invalid() {
        assert_eq!(pack("bad/name").suggested_name(), "1.20.1-fabric-0.15.0");
        assert_eq!(pack("我的整合包").suggested_name(), "我的整合包");
    }

    #[test]
    fn install_spec_keeps_minecraft_and_loaders() {
        let spec = pack("Pack").install_spec("实例");
        assert_eq!(spec.version_id, "1.20.1");
        assert_eq!(spec.version_name, "实例");
        assert_eq!(spec.loaders.len(), 1);
        assert_eq!(spec.loaders[0].kind, LoaderKind::Fabric);
        assert_eq!(spec.loaders[0].version, "0.15.0");
    }
}
