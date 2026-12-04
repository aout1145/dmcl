//! Forge 与 NeoForge 共用的 `mods.toml` 结构。

use std::collections::BTreeMap;

use serde::Deserialize;

use super::{non_empty, parse_side, ParsedMod, StringList};
use crate::mods::meta::{Environment, ModConflict, ModDependency, ModKind, ModMeta};

#[derive(Deserialize)]
struct ForgeModsToml {
    #[serde(default, rename = "loaderVersion")]
    loader_version: Option<String>,
    #[serde(default)]
    license: Option<String>,
    /// 文件级的 logo，部分模组放在 `[[mods]]` 之外。
    #[serde(default, rename = "logoFile")]
    logo_file: Option<String>,
    #[serde(default)]
    mods: Vec<ForgeMod>,
    #[serde(default)]
    dependencies: BTreeMap<String, Vec<ForgeDependency>>,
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
    #[serde(default)]
    authors: Option<StringList>,
    #[serde(default, rename = "displayURL")]
    display_url: Option<String>,
    #[serde(default, rename = "logoFile")]
    logo_file: Option<String>,
}

#[derive(Deserialize)]
struct ForgeDependency {
    #[serde(default, rename = "modId")]
    mod_id: String,
    #[serde(default)]
    mandatory: bool,
    #[serde(default, rename = "versionRange")]
    version_range: Option<String>,
    #[serde(default)]
    side: Option<String>,
    /// NeoForge 用 `type = "required" | "optional" | "incompatible" | "discouraged"`。
    #[serde(default, rename = "type")]
    dep_type: Option<String>,
}

/// 解析一份 `mods.toml` 或 `neoforge.mods.toml`。
///
/// `kind` 是文件对应的默认加载器；`mods.toml` 的依赖里出现 `neoforge` 时按 NeoForge 处理，
/// 兼容 1.20.2–1.20.4 仍使用 `mods.toml` 的 NeoForge。1.20.1 的 Forge 与 NeoForge 共用
/// `mods.toml` 和 `forge` 加载器 id，单看 jar 无法区分。
pub(crate) fn parse(text: &str, kind: ModKind) -> Vec<ParsedMod> {
    let Ok(document) = toml::from_str::<ForgeModsToml>(text) else {
        return Vec::new();
    };
    let license = non_empty(document.license);
    let loader_version = non_empty(document.loader_version);
    let file_logo = non_empty(document.logo_file);
    let mut dependencies_by_mod = document.dependencies;
    let mut properties_by_mod = document.modproperties;

    document
        .mods
        .into_iter()
        .filter_map(|module| {
            let id = non_empty(Some(module.mod_id))?;
            let deps = dependencies_by_mod.remove(&id).unwrap_or_default();
            let icon_path = non_empty(module.logo_file)
                .or_else(|| {
                    take_properties(&mut properties_by_mod, &id)
                        .and_then(|properties| non_empty(properties.catalogue_image_icon))
                })
                .or_else(|| file_logo.clone());
            let has_neoforge = deps
                .iter()
                .any(|dependency| dependency.mod_id.eq_ignore_ascii_case("neoforge"));
            let kind = if kind == ModKind::Forge && has_neoforge {
                ModKind::NeoForge
            } else {
                kind
            };

            let mut loader_range = loader_version.clone();
            let mut minecraft_range = None;
            let mut dependencies = Vec::new();
            let mut conflicts = Vec::new();
            for dependency in deps {
                let Some(dep_id) = non_empty(Some(dependency.mod_id)) else {
                    continue;
                };
                let version_range = non_empty(dependency.version_range);
                if dep_id.eq_ignore_ascii_case("minecraft") {
                    minecraft_range = version_range;
                    continue;
                }
                if dep_id.eq_ignore_ascii_case("forge") || dep_id.eq_ignore_ascii_case("neoforge") {
                    if loader_range.is_none() {
                        loader_range = version_range;
                    }
                    continue;
                }

                let side = dependency.side.as_deref().and_then(parse_side);
                let (required, incompatible) = match dependency.dep_type.as_deref() {
                    Some(value)
                        if value.eq_ignore_ascii_case("incompatible")
                            || value.eq_ignore_ascii_case("discouraged") =>
                    {
                        (false, true)
                    }
                    Some(value) if value.eq_ignore_ascii_case("required") => (true, false),
                    Some(value) if value.eq_ignore_ascii_case("optional") => (false, false),
                    _ => (dependency.mandatory, false),
                };
                if incompatible {
                    conflicts.push(ModConflict {
                        id: dep_id,
                        version_range,
                        side,
                    });
                } else {
                    dependencies.push(ModDependency {
                        id: dep_id,
                        version_range,
                        required,
                        side,
                    });
                }
            }

            Some(ParsedMod {
                meta: ModMeta {
                    kind,
                    id: id.clone(),
                    name: non_empty(module.display_name).unwrap_or(id),
                    version: non_empty(module.version),
                    icon: None,
                    description: non_empty(module.description),
                    authors: author_list(module.authors),
                    license: license.clone(),
                    homepage: non_empty(module.display_url),
                    environment: Environment::Both,
                    loader_range,
                    minecraft_range,
                    dependencies,
                    conflicts,
                },
                icon_path,
            })
        })
        .collect()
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

fn author_list(value: Option<StringList>) -> Vec<String> {
    match value {
        Some(StringList::One(text)) => text
            .split(',')
            .filter_map(|author| non_empty(Some(author.to_string())))
            .collect(),
        Some(StringList::Many(values)) => values
            .into_iter()
            .filter_map(|author| non_empty(Some(author)))
            .collect(),
        None => Vec::new(),
    }
}
