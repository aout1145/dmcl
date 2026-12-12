//! 没有加载器元数据时的 FML 识别：服务注册与 coremod 清单标记。

use std::fs::File;

use zip::ZipArchive;

use super::{read_text, MAX_META_BYTES};

/// FML 在 `mods/` 里扫描的服务接口（见 Forge 的 `ModDirTransformerDiscoverer`）。
///
/// 这类 jar 由 ModLauncher 作为转换服务加载，不一定声明 `mods.toml`。
const FML_SERVICES: [&str; 3] = [
    "cpw.mods.modlauncher.api.ITransformationService",
    "net.minecraftforge.forgespi.locating.IModLocator",
    "net.minecraftforge.forgespi.locating.IDependencyLocator",
];

/// `META-INF/MANIFEST.MF` 里表示 coremod 的属性；Manifest 属性名大小写不敏感。
const COREMOD_ATTRIBUTES: [&str; 2] = ["fmlcoreplugin", "tweakclass"];

/// jar 声明的 FML 入口。
pub(crate) struct Declarations {
    /// 服务文件里的实现类。
    pub(crate) services: Vec<String>,
    /// `TweakClass` / `FMLCorePlugin` 的值。
    pub(crate) coremods: Vec<String>,
}

impl Declarations {
    pub(crate) fn is_empty(&self) -> bool {
        self.services.is_empty() && self.coremods.is_empty()
    }

    pub(crate) fn classes(&self) -> impl Iterator<Item = &str> {
        self.services
            .iter()
            .chain(&self.coremods)
            .map(String::as_str)
    }
}

/// 读取 jar 声明的 FML 服务实现和 coremod 清单属性。
pub(crate) fn declarations(archive: &mut ZipArchive<File>) -> Declarations {
    let services: Vec<String> = archive
        .file_names()
        .filter_map(Result::ok)
        .filter(|name| {
            name.strip_prefix("META-INF/services/")
                .is_some_and(|service| FML_SERVICES.contains(&service))
        })
        .map(|name| name.into_owned())
        .collect();

    let mut implementations = Vec::new();
    for service in services {
        let Some(text) = read_text(archive, &service, MAX_META_BYTES) else {
            continue;
        };
        implementations.extend(
            text.lines()
                .map(str::trim)
                .filter(|line| !line.is_empty() && !line.starts_with('#'))
                .map(str::to_string),
        );
    }

    let coremods = read_text(archive, "META-INF/MANIFEST.MF", MAX_META_BYTES)
        .map(|manifest| coremod_classes(&manifest))
        .unwrap_or_default();

    Declarations {
        services: implementations,
        coremods,
    }
}

fn coremod_classes(manifest: &str) -> Vec<String> {
    manifest
        .lines()
        .filter_map(|line| {
            let (key, value) = line.split_once(':')?;
            COREMOD_ATTRIBUTES
                .contains(&key.trim().to_ascii_lowercase().as_str())
                .then(|| value.trim().to_string())
                .filter(|value| !value.is_empty())
        })
        .collect()
}
