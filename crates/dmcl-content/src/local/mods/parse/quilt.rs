//! Quilt 的 `quilt.mod.json`。

use std::fs::File;

use serde::Deserialize;
use zip::ZipArchive;

use super::icon::IconSpec;
use super::{non_empty, read_text, ParsedMod, MAX_META_BYTES};
use crate::local::mods::meta::ParsedMeta;
use crate::model::ModLoader;

#[derive(Deserialize)]
struct QuiltModJson {
    #[serde(default)]
    quilt_loader: Option<QuiltLoader>,
}

#[derive(Deserialize)]
struct QuiltLoader {
    id: String,
    #[serde(default)]
    version: Option<String>,
    #[serde(default)]
    metadata: Option<QuiltMetadata>,
}

#[derive(Deserialize, Default)]
struct QuiltMetadata {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    icon: Option<IconSpec>,
}

pub(crate) fn parse(archive: &mut ZipArchive<File>) -> Option<ParsedMod> {
    let text = read_text(archive, "quilt.mod.json", MAX_META_BYTES)?;
    let json: QuiltModJson = serde_json::from_str(&text).ok()?;
    let loader = json.quilt_loader?;
    let id = non_empty(Some(loader.id))?;
    let metadata = loader.metadata.unwrap_or_default();

    Some(ParsedMod {
        meta: ParsedMeta {
            loader: Some(ModLoader::Quilt),
            id: Some(id.clone()),
            name: non_empty(metadata.name).unwrap_or(id),
            version: non_empty(loader.version),
            description: non_empty(metadata.description),
            icon: None,
        },
        icon_path: metadata.icon.and_then(IconSpec::path),
    })
}
