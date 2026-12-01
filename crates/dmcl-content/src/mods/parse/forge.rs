//! Forge 的 `META-INF/mods.toml`，以及旧版 `mcmod.info` 的解析与合并。

use std::fs::File;

use serde::Deserialize;
use zip::ZipArchive;

use super::{non_empty, read_text, xforge, ParsedMod, StringList, MAX_META_BYTES};
use crate::mods::meta::{Environment, ModDependency, ModKind, ModMeta};

pub(crate) fn parse(archive: &mut ZipArchive<File>) -> Vec<ParsedMod> {
    let legacy = parse_legacy(archive);
    let Some(text) = read_text(archive, "META-INF/mods.toml", MAX_META_BYTES) else {
        return legacy;
    };
    merge_legacy(xforge::parse(&text, ModKind::Forge), legacy)
}

#[derive(Deserialize)]
#[serde(untagged)]
enum LegacyDocument {
    List(Vec<LegacyMod>),
    Root {
        #[serde(default, rename = "modList")]
        mod_list: Vec<LegacyMod>,
    },
}

#[derive(Deserialize, Default)]
struct LegacyMod {
    #[serde(default)]
    modid: Option<String>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    version: Option<String>,
    #[serde(default)]
    mcversion: Option<String>,
    #[serde(default, rename = "acceptedMinecraftVersions")]
    accepted_minecraft_versions: Option<String>,
    #[serde(default, rename = "authorList")]
    author_list: StringList,
    #[serde(default)]
    url: Option<String>,
    #[serde(default, rename = "logoFile")]
    logo_file: Option<String>,
    #[serde(default)]
    dependencies: StringList,
    #[serde(default, rename = "requiredMods")]
    required_mods: StringList,
}

fn parse_legacy(archive: &mut ZipArchive<File>) -> Vec<ParsedMod> {
    let Some(text) = read_text(archive, "mcmod.info", MAX_META_BYTES) else {
        return Vec::new();
    };
    let Ok(document) = serde_json::from_str::<LegacyDocument>(&text) else {
        return Vec::new();
    };
    let mods = match document {
        LegacyDocument::List(mods) => mods,
        LegacyDocument::Root { mod_list } => mod_list,
    };
    mods.into_iter().filter_map(legacy_mod).collect()
}

fn legacy_mod(module: LegacyMod) -> Option<ParsedMod> {
    let name = module.name;
    let id = non_empty(module.modid).or_else(|| non_empty(name.clone()))?;
    let name = non_empty(name).unwrap_or_else(|| id.clone());

    let mut dependencies = Vec::new();
    for dependency in module.dependencies.into_vec() {
        add_dependency(&mut dependencies, dependency, None);
    }
    for required in module.required_mods.into_vec() {
        match required.split_once(':') {
            Some((id, range)) => add_dependency(
                &mut dependencies,
                id.to_string(),
                non_empty(Some(range.to_string())),
            ),
            None => add_dependency(&mut dependencies, required, None),
        }
    }

    Some(ParsedMod {
        meta: ModMeta {
            kind: ModKind::Forge,
            id,
            name,
            version: non_empty(module.version),
            icon: None,
            description: non_empty(module.description),
            authors: module
                .author_list
                .into_vec()
                .into_iter()
                .filter_map(|author| non_empty(Some(author)))
                .collect(),
            license: None,
            homepage: non_empty(module.url),
            environment: Environment::Both,
            loader_range: None,
            minecraft_range: non_empty(module.mcversion)
                .or_else(|| non_empty(module.accepted_minecraft_versions)),
            dependencies,
            conflicts: Vec::new(),
        },
        icon_path: non_empty(module.logo_file),
    })
}

fn add_dependency(
    dependencies: &mut Vec<ModDependency>,
    id: String,
    version_range: Option<String>,
) {
    let id = id.trim();
    if id.is_empty() {
        return;
    }
    if let Some(existing) = dependencies
        .iter_mut()
        .find(|dependency| dependency.id.eq_ignore_ascii_case(id))
    {
        if existing.version_range.is_none() {
            existing.version_range = version_range;
        }
    } else {
        dependencies.push(ModDependency {
            id: id.to_string(),
            version_range,
            required: true,
            side: None,
        });
    }
}

fn merge_legacy(mut parsed: Vec<ParsedMod>, legacy: Vec<ParsedMod>) -> Vec<ParsedMod> {
    for old in legacy {
        if let Some(existing) = parsed
            .iter_mut()
            .find(|parsed| parsed.meta.id.eq_ignore_ascii_case(&old.meta.id))
        {
            fill_missing(existing, &old);
        } else {
            parsed.push(old);
        }
    }
    parsed
}

/// 新版元数据优先，旧版 `mcmod.info` 只补空字段。
fn fill_missing(target: &mut ParsedMod, source: &ParsedMod) {
    if target.meta.name == target.meta.id && source.meta.name != source.meta.id {
        target.meta.name = source.meta.name.clone();
    }
    if target.meta.version.is_none() {
        target.meta.version = source.meta.version.clone();
    }
    if target.meta.description.is_none() {
        target.meta.description = source.meta.description.clone();
    }
    if target.meta.authors.is_empty() {
        target.meta.authors = source.meta.authors.clone();
    }
    if target.meta.license.is_none() {
        target.meta.license = source.meta.license.clone();
    }
    if target.meta.homepage.is_none() {
        target.meta.homepage = source.meta.homepage.clone();
    }
    if target.meta.environment == Environment::Both && source.meta.environment != Environment::Both
    {
        target.meta.environment = source.meta.environment;
    }
    if target.meta.loader_range.is_none() {
        target.meta.loader_range = source.meta.loader_range.clone();
    }
    if target.meta.minecraft_range.is_none() {
        target.meta.minecraft_range = source.meta.minecraft_range.clone();
    }
    if target.meta.dependencies.is_empty() {
        target.meta.dependencies = source.meta.dependencies.clone();
    }
    if target.meta.conflicts.is_empty() {
        target.meta.conflicts = source.meta.conflicts.clone();
    }
    if target.icon_path.is_none() {
        target.icon_path = source.icon_path.clone();
    }
}
