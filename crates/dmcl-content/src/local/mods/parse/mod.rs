//! jar 内各加载器元数据的解析调度。

mod fabric;
mod fml;
mod forge;
mod icon;
mod neoforge;
mod optifine;
mod quilt;
mod xforge;

use std::fs::File;
use std::io::Read;
use std::path::Path;

use zip::ZipArchive;

use super::meta::ParsedMeta;
use crate::model::ModLoader;

/// 单个元数据文件允许的最大解压大小。
const MAX_META_BYTES: u64 = 4 * 1024 * 1024;

/// 已解析、但图标还没从 jar 里读出来的模组。
pub(crate) struct ParsedMod {
    pub(crate) meta: ParsedMeta,
    /// 元数据里声明的图标路径；读不到时再走回退路径。
    pub(crate) icon_path: Option<String>,
}

/// 打开一个 jar，解析所有能识别的加载器元数据。
pub(crate) fn parse(path: &Path) -> Vec<ParsedMeta> {
    let Ok(file) = File::open(path) else {
        return Vec::new();
    };
    let Ok(mut archive) = ZipArchive::new(file) else {
        return Vec::new();
    };

    let mut parsed = Vec::new();
    if let Some(meta) = fabric::parse(&mut archive) {
        parsed.push(meta);
    }
    if let Some(meta) = quilt::parse(&mut archive) {
        parsed.push(meta);
    }
    parsed.extend(forge::parse(&mut archive));
    parsed.extend(neoforge::parse(&mut archive));

    // 没有 Forge 系元数据时，FML 服务和 1.12 的 coremod 标记同样说明它由 Forge 加载。
    // OptiFine 的元数据无法直接用，名称、版本和图标按它自己的方式补齐。
    let declarations = fml::declarations(&mut archive);
    let optifine_meta = parsed.iter().any(is_optifine_meta);
    if let Some(meta) = optifine::parse(&mut archive, &declarations, optifine_meta) {
        // 旧版 OptiFine 没有元数据；新版的 `mods.toml` 版本固定为 1.0.0，也没有图标。
        parsed.retain(|mod_meta| !is_optifine_meta(mod_meta));
        parsed.push(meta);
    } else if !declarations.is_empty() {
        let has_forge_meta = parsed.iter().any(|parsed| {
            matches!(
                parsed.meta.loader,
                Some(ModLoader::Forge | ModLoader::NeoForge)
            )
        });
        if !has_forge_meta {
            let generic = file_stem(path).map(|name| ParsedMod {
                meta: ParsedMeta {
                    loader: Some(ModLoader::Forge),
                    id: None,
                    name,
                    version: None,
                    description: None,
                    icon: None,
                },
                icon_path: None,
            });
            parsed.extend(generic);
        }
    }

    for parsed_mod in &mut parsed {
        if let Some(icon) = icon::load(
            &mut archive,
            parsed_mod.icon_path.as_deref(),
            parsed_mod.meta.id.as_deref(),
        ) {
            parsed_mod.meta.icon = Some(icon);
        }
    }
    parsed
        .into_iter()
        .map(|parsed_mod| parsed_mod.meta)
        .collect()
}

/// jar 文件名去掉 `.jar` / `.disabled`，作为没有元数据时的显示名。
fn file_stem(path: &Path) -> Option<String> {
    let name = path.file_name()?.to_str()?;
    let name = name.strip_suffix(".disabled").unwrap_or(name);
    Path::new(name).file_stem()?.to_str().map(str::to_string)
}

/// 从 `mods.toml` / `mcmod.info` 解析出的 OptiFine 条目。
fn is_optifine_meta(meta: &ParsedMod) -> bool {
    meta.meta.loader == Some(ModLoader::Forge)
        && meta
            .meta
            .id
            .as_deref()
            .is_some_and(|id| id.eq_ignore_ascii_case("optifine"))
}

pub(crate) fn read_entry(
    archive: &mut ZipArchive<File>,
    name: &str,
    limit: u64,
) -> Option<Vec<u8>> {
    let mut entry = archive.by_name(name).ok()?;
    if entry.size() > limit {
        return None;
    }
    let mut bytes = Vec::new();
    entry
        .by_ref()
        .take(limit + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    (bytes.len() as u64 <= limit).then_some(bytes)
}

pub(crate) fn read_text(archive: &mut ZipArchive<File>, name: &str, limit: u64) -> Option<String> {
    let bytes = read_entry(archive, name, limit)?;
    let text = String::from_utf8(bytes).ok()?;
    Some(text.strip_prefix('\u{feff}').unwrap_or(&text).to_string())
}

/// 去掉首尾空白，空串视为没有值。
pub(crate) fn non_empty(value: Option<String>) -> Option<String> {
    value
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}
