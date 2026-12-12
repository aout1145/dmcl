//! Fabric 的 `fabric.mod.json`。

use std::fs::File;

use serde::Deserialize;
use zip::ZipArchive;

use super::icon::IconSpec;
use super::{non_empty, read_text, ParsedMod, MAX_META_BYTES};
use crate::local::mods::meta::ParsedMeta;
use crate::model::ModLoader;

#[derive(Deserialize)]
struct FabricModJson {
    id: String,
    #[serde(default)]
    version: Option<String>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    icon: Option<IconSpec>,
}

pub(crate) fn parse(archive: &mut ZipArchive<File>) -> Option<ParsedMod> {
    let text = read_text(archive, "fabric.mod.json", MAX_META_BYTES)?;
    let json: FabricModJson = serde_json::from_str(&text).ok()?;
    let id = non_empty(Some(json.id))?;
    let name = non_empty(json.name).unwrap_or_else(|| id.clone());

    Some(ParsedMod {
        meta: ParsedMeta {
            loader: Some(ModLoader::Fabric),
            id: Some(id),
            name,
            version: non_empty(json.version),
            description: non_empty(json.description),
            icon: None,
        },
        icon_path: json.icon.and_then(IconSpec::path),
    })
}
