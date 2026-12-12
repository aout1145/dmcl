//! Forge 与 NeoForge 共用的 `mods.toml` 结构。

use std::collections::BTreeMap;

use serde::Deserialize;

use super::{non_empty, ParsedMod};
use crate::local::mods::meta::ParsedMeta;
use crate::model::ModLoader;

#[derive(Deserialize)]
struct ForgeModsToml {
    #[serde(default, rename = "logoFile")]
    logo_file: Option<String>,
    #[serde(default)]
    mods: Vec<ForgeMod>,
    /// 只用来区分 Forge 与 NeoForge：依赖本身不进入模型。
    #[serde(default)]
    dependencies: BTreeMap<String, toml::Value>,
    /// CurseForge 的模组图标放在 `[modproperties.<modid>]` 里。
    #[serde(default)]
    modproperties: BTreeMap<String, ForgeModProperties>,
}

#[derive(Deserialize, Default)]
struct ForgeModProperties {
    #[serde(default, rename = "catalogueImageIcon")]
    catalogue_image_icon: Option<String>,
}

#[derive(Deserialize)]
struct ForgeMod {
    #[serde(default, rename = "modId")]
    mod_id: String,
    #[serde(default)]
    version: Option<String>,
    #[serde(default, rename = "displayName")]
    display_name: Option<String>,
    #[serde(default)]
    description: Option<String>,
    #[serde(default, rename = "logoFile")]
    logo_file: Option<String>,
}

/// 解析一份 `mods.toml` 或 `neoforge.mods.toml`。
///
/// `kind` 是文件对应的默认加载器；`mods.toml` 的依赖里出现 `neoforge` 时按 NeoForge 处理，
/// 兼容 1.20.2–1.20.4 仍使用 `mods.toml` 的 NeoForge。1.20.1 的 Forge 与 NeoForge 共用
/// `mods.toml` 和 `forge` 加载器 id，单看 jar 无法区分。
pub(crate) fn parse(text: &str, loader: ModLoader) -> Vec<ParsedMod> {
    let Ok(document) = toml::from_str::<ForgeModsToml>(text) else {
        return Vec::new();
    };
    let file_logo = non_empty(document.logo_file);
    let mut properties_by_mod = document.modproperties;

    document
        .mods
        .into_iter()
        .filter_map(|module| {
            let id = non_empty(Some(module.mod_id))?;
            let icon_path = non_empty(module.logo_file)
                .or_else(|| {
                    take_properties(&mut properties_by_mod, &id)
                        .and_then(|properties| non_empty(properties.catalogue_image_icon))
                })
                .or_else(|| file_logo.clone());
            let loader = if loader == ModLoader::Forge
                && depends_on_neoforge(document.dependencies.get(&id))
            {
                ModLoader::NeoForge
            } else {
                loader
            };

            Some(ParsedMod {
                meta: ParsedMeta {
                    loader: Some(loader),
                    id: Some(id.clone()),
                    name: non_empty(module.display_name).unwrap_or(id),
                    version: non_empty(module.version),
                    description: non_empty(module.description),
                    icon: None,
                },
                icon_path,
            })
        })
        .collect()
}

fn depends_on_neoforge(value: Option<&toml::Value>) -> bool {
    value
        .and_then(toml::Value::as_array)
        .is_some_and(|dependencies| {
            dependencies.iter().any(|dependency| {
                dependency
                    .get("modId")
                    .and_then(toml::Value::as_str)
                    .is_some_and(|id| id.eq_ignore_ascii_case("neoforge"))
            })
        })
}

/// 取出某个模组的 `[modproperties.<modid>]`；键名大小写不敏感。
fn take_properties(
    properties: &mut BTreeMap<String, ForgeModProperties>,
    id: &str,
) -> Option<ForgeModProperties> {
    let key = properties
        .keys()
        .find(|key| key.eq_ignore_ascii_case(id))?
        .clone();
    properties.remove(&key)
}
