//! Forge 的 `META-INF/mods.toml`，以及旧版 `mcmod.info` 的解析与合并。

use std::fs::File;

use serde::Deserialize;
use zip::ZipArchive;

use super::{non_empty, read_text, xforge, ParsedMod, MAX_META_BYTES};
use crate::local::mods::meta::ParsedMeta;
use crate::model::ModLoader;

pub(crate) fn parse(archive: &mut ZipArchive<File>) -> Vec<ParsedMod> {
    let legacy = parse_legacy(archive);
    let Some(text) = read_text(archive, "META-INF/mods.toml", MAX_META_BYTES) else {
        return legacy;
    };
    merge_legacy(xforge::parse(&text, ModLoader::Forge), legacy)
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
    #[serde(default, rename = "logoFile")]
    logo_file: Option<String>,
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

    Some(ParsedMod {
        meta: ParsedMeta {
            loader: Some(ModLoader::Forge),
            id: Some(id),
            name,
            version: non_empty(module.version),
            description: non_empty(module.description),
            icon: None,
        },
        icon_path: non_empty(module.logo_file),
    })
}

fn merge_legacy(mut parsed: Vec<ParsedMod>, legacy: Vec<ParsedMod>) -> Vec<ParsedMod> {
    for old in legacy {
        let position = old.meta.id.as_deref().and_then(|old_id| {
            parsed.iter().position(|parsed| {
                parsed
                    .meta
                    .id
                    .as_deref()
                    .is_some_and(|id| id.eq_ignore_ascii_case(old_id))
            })
        });
        match position {
            Some(index) => fill_missing(&mut parsed[index], &old),
            None => parsed.push(old),
        }
    }
    parsed
}

/// 新版元数据优先，旧版 `mcmod.info` 只补空字段。
fn fill_missing(target: &mut ParsedMod, source: &ParsedMod) {
    if target.meta.id.as_deref() == Some(target.meta.name.as_str())
        && source.meta.name != source.meta.id.as_deref().unwrap_or_default()
    {
        target.meta.name = source.meta.name.clone();
    }
    if target.meta.version.is_none() {
        target.meta.version = source.meta.version.clone();
    }
    if target.meta.description.is_none() {
        target.meta.description = source.meta.description.clone();
    }
    if target.icon_path.is_none() {
        target.icon_path = source.icon_path.clone();
    }
}
